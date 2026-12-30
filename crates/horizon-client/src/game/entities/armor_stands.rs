//! Armor stands: `ArmorStandItem.useOn` placement (snapped to 45 degrees),
//! falling, `interactAt` equipment swaps by clicked height, the two-hit break
//! of `hurtServer` (creative breaks at once), and `ArmorStandRenderer` with
//! the default pose, the hit wobble and humanoid armor layers.
use super::entity::Entity;
use super::{Game, InteractTarget};
use horizon_assets::resource_source::ResourceSource;
use horizon_client::{
    Result,
    cit::{Hand, Kind, Rule},
    cit_armor,
    entities::ArmorStand,
    items::ItemStack,
    mesher::Vertex,
    mobs::{Mob, Part, Species, Who, anim::Poses, skin::Retained},
    trims::{TrimOverride, TrimRegistry, TrimTexture},
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::attributes::{Modifier, Operation};
use mod_api::HiddenParts;
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};
pub(super) const TYPE_ID: &str = "minecraft:armor_stand";
/// `ArmorStand.handleEntityEvent` 32: a first hit, which wobbles the stand and
/// plays its hit sound on each client.
pub(super) const ARMOR_STAND_HIT_EVENT: i8 = 32;
/// Build the living-drops input at the loot-source boundary, before equipment pops.
fn armor_stand_dying_drops<'a>(
    stand: &ArmorStand,
    mob_drops: bool,
    dying: super::creatures::DyingDrops<'a>,
    roll: impl FnOnce(&str) -> Vec<horizon_world::loot::LootStack>,
) -> (super::creatures::DyingDrops<'a>, Vec<(ItemStack, [f64; 3])>) {
    let stacks = if stand.small || !mob_drops {
        Vec::new()
    } else {
        roll("minecraft:entities/armor_stand")
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(|stack| {
                (
                    super::creatures::from_loot(stack),
                    [stand.position.x, stand.position.y, stand.position.z],
                )
            })
            .collect()
    };
    (dying, stacks)
}

#[cfg(test)]
mod death_loot_tests {
    use super::*;

    #[test]
    fn loot_source_stacks_reach_dying_drops_and_obey_gates() {
        for (small, mob_drops) in [(false, true), (true, true), (false, false), (true, false)] {
            let mut stand = ArmorStand::new(42, Vec3::new(1.5, 64.0, -2.5), 0.0);
            stand.small = small;
            let dying = super::super::creatures::DyingDrops {
                entity: stand.id,
                kind: "minecraft:armor_stand",
                player: None,
                source: None,
                recently_hit: false,
                mint: None,
            };
            let mut called = false;
            let (dying, stacks) = armor_stand_dying_drops(&stand, mob_drops, dying, |table| {
                assert_eq!(table, "minecraft:entities/armor_stand");
                called = true;
                // A fake table source; no prepared vanilla resources or Game required.
                let stack = horizon_world::loot::LootStack {
                    item: "minecraft:stick".into(),
                    count: 3,
                    damage: 0,
                    enchantments: Vec::new(),
                    potion: None,
                    map: false,
                    exploration: None,
                    ominous_amplifier: None,
                    stew_effects: Vec::new(),
                    names: Vec::new(),
                    components: Vec::new(),
                };
                let mut empty = stack.clone();
                empty.count = 0;
                vec![stack, empty]
            });
            assert_eq!(dying.entity, 42);
            assert_eq!(dying.kind, "minecraft:armor_stand");
            assert_eq!(called, !small && mob_drops);
            if !small && mob_drops {
                assert_eq!(stacks.len(), 1);
                assert_eq!(stacks[0].0.item.as_ref(), "minecraft:stick");
                assert_eq!(stacks[0].0.count, 3);
                assert_eq!(stacks[0].1, [1.5, 64.0, -2.5]);
            } else {
                assert!(stacks.is_empty());
            }
        }
    }
}

/// Velocity `AbstractMinecart.push` adds: the cart, and a quarter on the stand.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CartShove {
    cart_x: f64,
    cart_z: f64,
    stand_x: f64,
    stand_z: f64,
}
/// `ArmorStand.pushEntities` for one cart. `None` when the cart is not the
/// plain rideable kind, the boxes miss, `distanceToSqr` is past 0.2, the
/// stand is a passenger of the cart, or the horizontal gap is under
/// `1.0E-4F` (where `AbstractMinecart.push` does nothing).
fn armor_stand_cart_shove(
    stand_pos: Vec3,
    stand_box: Aabb,
    cart_pos: Vec3,
    cart_box: Aabb,
    kind: super::minecarts::CartKind,
    cart_carries_stand: bool,
) -> Option<CartShove> {
    if kind != super::minecarts::CartKind::Rideable
        || cart_carries_stand
        || !stand_box.intersects(cart_box)
    {
        return None;
    }
    let (dx, dy, dz) = (
        stand_pos.x - cart_pos.x,
        stand_pos.y - cart_pos.y,
        stand_pos.z - cart_pos.z,
    );
    if dx * dx + dy * dy + dz * dz > 0.2 {
        return None;
    }
    let (xa, za) = super::minecarts::cart_push_from(stand_pos, cart_pos)?;
    Some(CartShove {
        cart_x: -xa,
        cart_z: -za,
        stand_x: xa / 4.0,
        stand_z: za / 4.0,
    })
}
/// `EquipmentLayerRenderer.getColorForLayer`
/// ([`horizon_client::mobs::render::armor_tint`]): a dyeable layer takes the
/// stack's `minecraft:dyed_color`, else its colour when undyed; any other layer
/// stays white, dyed or not. 0: the layer is not drawn. The result is in the
/// renderer's byte order (R and B swapped).
fn layer_color(undyed: Option<u32>, stack: Option<&ItemStack>) -> u32 {
    horizon_client::mobs::render::armor_tint(undyed, stack)
}

/// Armor stand models and the humanoid layers of every equipment asset.
pub(super) struct ArmorStandAssets {
    /// Shared (`Arc`) so the GPU path (`mobs::skin`) keeps one stored copy of each.
    pub main: Option<Arc<Part>>,
    pub small: Option<Arc<Part>>,
    /// (slot model suffix, small) -> model.
    pub layers: HashMap<(&'static str, bool), Arc<Part>>,
    /// The player's armour models by slot (helmet, chestplate, leggings, boots).
    pub player: HashMap<&'static str, Part>,
    /// asset id -> layer kind (humanoid / humanoid_leggings / wolf_body / horse_body...) -> each
    /// layer's (texture, colour when undyed: `None` when it isn't dyeable), in order.
    pub equipment: HashMap<String, HashMap<String, Vec<(String, Option<u32>)>>>,
    /// asset id -> `trim_overrides`.
    pub trim_overrides: HashMap<String, Vec<TrimOverride>>,
    pub trims: TrimRegistry,
    /// The resources the trim textures are made from.
    pub root: ResourceSource,
    /// Differs for every load: draws kept from another one are stale.
    generation: u64,
}
fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
impl ArmorStandAssets {
    pub fn load(
        root: &ResourceSource,
        document: Option<&horizon_client::mobs::EntityModelDocument>,
    ) -> Self {
        let load = |key: &str| document.and_then(|document| document.model(key));
        let mut layers = HashMap::new();
        let mut player = HashMap::new();
        for slot in ["helmet", "chestplate", "leggings", "boots"] {
            if let Some(mut part) = load(&format!("minecraft:player#{slot}")) {
                // The player's armour bends with its limbs (`set_player_pose`).
                part.split_limbs();
                player.insert(slot, part);
            }
            for (small, model) in [(false, "armor_stand"), (true, "armor_stand_small")] {
                if let Some(part) = load(&format!("minecraft:{model}#{slot}")) {
                    layers.insert((slot, small), Arc::new(part));
                }
            }
        }
        for (key, name) in [
            ("minecraft:elytra#main", "elytra"),
            ("minecraft:elytra_baby#main", "elytra_baby"),
        ] {
            if let Some(part) = load(key) {
                player.insert(name, part);
            }
        }
        let mut equipment = HashMap::new();
        let mut trim_overrides = HashMap::new();
        // EquipmentAssetManager reads resolved resources in every namespace.
        for namespace in root.namespaces("assets") {
            let prefix = format!("assets/{namespace}/equipment/");
            for path in root.list(&prefix) {
                let Some(name) = path
                    .strip_prefix(&prefix)
                    .and_then(|path| path.strip_suffix(".json"))
                else {
                    continue;
                };
                let Ok(v) = root
                    .read(&path)
                    .map(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes))
                else {
                    continue;
                };
                let Ok(v) = v else { continue };
                let id = format!("{namespace}:{name}");
                let mut kinds = HashMap::new();
                for kind in [
                    "humanoid",
                    "humanoid_leggings",
                    "humanoid_baby",
                    "wings",
                    "wolf_body",
                    "horse_body",
                    "llama_body",
                    "nautilus_body",
                ] {
                    // Every layer of the kind: leather's overlay is layer 1.
                    let layers: Vec<(String, Option<u32>)> = v["layers"][kind]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|layer| {
                            let tex = layer["texture"].as_str().unwrap_or(&id);
                            let (tex_namespace, tex) =
                                tex.split_once(':').unwrap_or(("minecraft", tex));
                            let sprite = match tex_namespace {
                                "minecraft" => format!("entity/equipment/{kind}/{tex}"),
                                other => format!("{other}:entity/equipment/{kind}/{tex}"),
                            };
                            // `Layer.dyeable`: `color_when_undyed` made opaque,
                            // 0 (drawn only when dyed) when it has none.
                            let undyed = layer.get("dyeable").filter(|d| !d.is_null()).map(|d| {
                                d["color_when_undyed"]
                                    .as_i64()
                                    .map_or(0, |c| c as u32 | 0xFF00_0000)
                            });
                            (sprite, undyed)
                        })
                        .collect();
                    if !layers.is_empty() {
                        kinds.insert(kind.to_owned(), layers);
                    }
                }
                trim_overrides.insert(id.clone(), TrimOverride::list(&v));
                equipment.insert(id, kinds);
            }
        }
        Self {
            main: load("minecraft:armor_stand#main").map(Arc::new),
            small: load("minecraft:armor_stand_small#main").map(Arc::new),
            layers,
            player,
            equipment,
            trim_overrides,
            trims: TrimRegistry::load(root),
            root: root.to_owned(),
            generation: next_generation(),
        }
    }
    /// Trim data of reloaded resources (the models stay).
    pub fn apply_resources(&mut self, fresh: Self) {
        self.equipment = fresh.equipment;
        self.trim_overrides = fresh.trim_overrides;
        self.trims = fresh.trims;
        self.root = fresh.root;
        self.generation = fresh.generation;
    }
    /// `TrimTextureKey`: the trim texture of `stack` on its humanoid
    /// layer (`humanoid` or `humanoid_leggings`), if it has a trim.
    fn trim_texture(&self, asset: &str, kind: &str, stack: &ItemStack) -> Option<TrimTexture> {
        let (material, pattern) =
            horizon_client::item_data::trim::named(stack.extra.as_ref()?.trim.as_ref()?)?;
        let overrides = self
            .trim_overrides
            .get(asset)
            .map_or(&[][..], Vec::as_slice);
        TrimTexture::resolve(&self.trims, overrides, material, pattern, kind)
    }
}
/// `HumanoidArmorLayer.renderArmorPiece` for a humanoid mob: per slot
/// (`equipment::ARMOR`'s order) the layers of the worn stack's own `equippable`
/// asset, in vanilla's layer type for that slot (a baby's `humanoid_baby` for
/// every slot, leggings' `humanoid_leggings`, else `humanoid`). A stack with no
/// asset, or worn in another slot, has none: `carved_pumpkin` and a stick in
/// the chest slot draw no layer (`shouldRender`). `EquipmentLayerRenderer.renderLayers`
/// adds the stack's trim on every layer type but `humanoid_baby`. The body slot's stack
/// draws its asset's `wolf_body` layers on a wolf (`WolfArmorLayer`) and
/// `horse_body` on a horse (`SimpleEquipmentLayer`), whatever slot the asset
/// names.
pub(super) fn worn_equipment_layers<'a>(
    m: &Mob,
    items: &horizon_client::items::Items,
    assets: &'a ArmorStandAssets,
) -> horizon_client::mobs::render::WornArmor<'a> {
    use horizon_items::equipment::{ARMOR, BODY, LEGS, SLOT_NAMES};
    if m.extra.equipment.is_empty() {
        return Default::default();
    }
    let body_kind = match m.species() {
        Species::Wolf => Some("wolf_body"),
        Species::Horse | Species::ZombieHorse | Species::SkeletonHorse => Some("horse_body"),
        Species::Llama | Species::TraderLlama => Some("llama_body"),
        Species::Nautilus | Species::ZombieNautilus => Some("nautilus_body"),
        _ => None,
    };
    let body = body_kind.and_then(|kind| {
        let stack = m.extra.slot_stack(BODY)?;
        let asset = horizon_client::item_sync::equippable(stack, items)?.asset_id?;
        // LlamaDecorLayer chooses the asset before looking up its layers.
        Some(
            assets
                .equipment
                .get(&asset)
                .and_then(|layers| layers.get(kind))
                .map_or(&[][..], Vec::as_slice),
        )
    });
    let armor = ARMOR.map(|slot| {
        // The effective stack: spawned equipment (`equip_stack`) keeps the
        // plain item here, its trim and enchantments only in the gear store.
        let stack = horizon_client::mobs::finalize::item_stack(m, slot)?;
        let index = ARMOR.iter().position(|&s| s == slot)?;
        let stack = horizon_client::mobs::render::drawn_armor(index, &stack).into_owned();
        let asset = horizon_client::item_sync::equippable(&stack, items)
            .filter(|e| e.slot == SLOT_NAMES[slot])
            .and_then(|e| e.asset_id)?;
        let kind = if m.is_baby() {
            "humanoid_baby"
        } else if slot == LEGS {
            "humanoid_leggings"
        } else {
            "humanoid"
        };
        let layers = assets.equipment.get(&asset)?.get(kind)?;
        let trim = (kind != "humanoid_baby")
            .then(|| assets.trim_texture(&asset, kind, &stack))
            .flatten()
            .map(|t| t.sprite());
        Some(horizon_client::mobs::render::WornPiece { layers, trim })
    });
    horizon_client::mobs::render::WornArmor { armor, body }
}
/// One armor-stand pass's shared state: the obstacle grid a stand's move
/// collides with (built at the first travelling stand), the scratch for its
/// neighbours, whether anything stops movers at all (asked once, by the first
/// stand that wants it, for the rest key), the stands environment damage
/// killed this pass, broken once the pass ends, and the stands whose
/// `deathTime` ran out this pass, discarded once the pass ends.
struct StandTickPass {
    obstacles: Option<horizon_client::entities::ObstacleGrid>,
    nearby: Vec<Aabb>,
    obstacle_free: Option<bool>,
    dead: Vec<(u32, &'static str)>,
    expired: Vec<u32>,
    /// Stands whose travel moved them this pass, by id.
    moved: Vec<u32>,
    /// `EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS` membership for armor stands,
    /// asked once per pass.
    powder_snow_walkable: bool,
}
impl Game<'_> {
    /// OptiFine CIT: the winning armour or elytra rule (`kind`) of the worn `stack`. No lookup
    /// without CIT rules.
    pub(super) fn cit_worn_rule(&self, kind: Kind, stack: &ItemStack) -> Option<&Rule> {
        let rules = &self.pack.item_renderer.cit.as_ref()?.rules;
        let item_max = self.items().get(&stack.item).map_or(0, |i| i.max_damage);
        horizon_client::item_render::cit::worn_rule(rules, kind, stack, item_max)
            .and_then(|i| rules.rules.get(i))
    }
    /// The atlas rect of an armour layer `texture` of equipment asset `asset`, or of the one CIT
    /// armour rule `cit` puts there when the atlas has it.
    fn armor_layer_rect(
        &self,
        cit: Option<&Rule>,
        asset: &str,
        kind: &str,
        texture: &str,
    ) -> Option<[f32; 4]> {
        let sprites = &self.gui.atlas.sprites;
        let r = cit_armor::worn_layer(cit, asset, kind, texture, |s| sprites.get(s))?;
        Some([r.u0, r.v0, r.u1, r.v1])
    }
    /// `HumanoidArmorLayer` for the player: (model, texture rect, colour,
    /// overlay) of each worn piece, head to feet.
    pub(in crate::game) fn player_armor_layers(&self) -> Vec<(&Part, [f32; 4], u32, u32, bool)> {
        self.stack_armor_layers(&self.armor)
    }
    /// First-person armor with the helmet slot omitted before resolving its textures.
    pub(in crate::game) fn player_armor_layers_without_helmet(
        &self,
    ) -> Vec<(&Part, [f32; 4], u32, u32, bool)> {
        let [_, chest, legs, feet] = self.armor.each_ref();
        self.armor_layers(
            [None, chest.as_ref(), legs.as_ref(), feet.as_ref()]
                .map(|stack| stack.map(|s| (&*s.item, Some(s)))),
        )
    }
    /// `HumanoidArmorLayer` for worn stacks (head to feet), trims included.
    pub(super) fn stack_armor_layers(
        &self,
        armor: &[Option<ItemStack>; 4],
    ) -> Vec<(&Part, [f32; 4], u32, u32, bool)> {
        self.armor_layers(
            armor
                .each_ref()
                .map(|s| s.as_ref().map(|s| (&*s.item, Some(s)))),
        )
    }
    /// `HumanoidArmorLayer` for another player's model: the armour it wears
    /// (`extra.equipment`, head to feet).
    pub(in crate::game) fn worn_armor_layers(
        &self,
        m: &Mob,
    ) -> Vec<(&Part, [f32; 4], u32, u32, bool)> {
        let e = &m.extra;
        self.armor_layers(
            horizon_items::equipment::ARMOR
                .map(|slot| e.slot_stack(slot).map(|stack| (&*stack.item, Some(stack)))),
        )
    }
    /// [`worn_equipment_layers`] on the game's item table and equipment assets.
    pub(in crate::game) fn mob_armor_layers(
        &self,
        m: &Mob,
    ) -> horizon_client::mobs::render::WornArmor<'_> {
        worn_equipment_layers(m, self.res.items(), &self.armor_stand_assets)
    }
    /// The layers of the armour items `worn` (with their stacks when known,
    /// for trims and CIT armour rules), head to feet.
    fn armor_layers(
        &self,
        worn: [Option<(&str, Option<&ItemStack>)>; 4],
    ) -> Vec<(&Part, [f32; 4], u32, u32, bool)> {
        let assets = &self.armor_stand_assets;
        let emissive = self
            .res
            .mob_data()
            .emissive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = Vec::new();
        // The entity drawn now, as a mod's `render_worn_equipment` and hidden stock layers let its
        // armour be drawn.
        let shown = horizon_client::mobs::render::shown_equipment();
        let hidden_stock = horizon_client::mobs::stock_layer_mask::hidden_stock_layers();
        use mod_api::{ArmorLayerSlot, EquipmentRenderPart as Drawn, EquipmentRenderSlot as Worn};
        for (item, (layer, slot, worn_slot, armor_slot)) in worn.into_iter().zip([
            ("helmet", "head", Worn::Head, ArmorLayerSlot::Head),
            ("chestplate", "chest", Worn::Chest, ArmorLayerSlot::Chest),
            ("leggings", "legs", Worn::Legs, ArmorLayerSlot::Legs),
            ("boots", "feet", Worn::Feet, ArmorLayerSlot::Feet),
        ]) {
            let Some((item, stack)) = item else {
                continue;
            };
            // A mod's appearance for the slot (`render_worn_appearance`).
            let index = match worn_slot {
                Worn::Chest => 1,
                Worn::Legs => 2,
                Worn::Feet => 3,
                _ => 0,
            };
            let replaced = horizon_client::mobs::render::shown_appearance()
                .is_some()
                .then(|| {
                    let worn = stack.cloned().unwrap_or_else(|| ItemStack::new(item, 1));
                    horizon_client::mobs::render::drawn_armor(index, &worn).into_owned()
                });
            let (item, stack) = match &replaced {
                Some(drawn) => (&*drawn.item, Some(drawn)),
                None => (item, stack),
            };
            if shown.hides(worn_slot, Drawn::Base) {
                continue;
            }
            let (show_base, show_trim, show_glint) = hidden_stock.armor_visibility(armor_slot);
            if !show_base && !show_trim && !show_glint {
                continue;
            }
            // HumanoidArmorLayer.renderArmorPiece: the stack's own
            // `equippable`, drawn when it has an asset and is worn in its slot.
            let equippable = match stack {
                Some(s) => horizon_client::item_sync::equippable(s, self.res.items()),
                None => horizon_client::item_sync::item_equippable(item, self.res.items()),
            };
            let Some(asset) = equippable
                .filter(|e| e.slot == slot)
                .and_then(|e| e.asset_id)
            else {
                continue;
            };
            let kind = if layer == "leggings" {
                "humanoid_leggings"
            } else {
                "humanoid"
            };
            let Some(layers) = assets.equipment.get(&asset).and_then(|k| k.get(kind)) else {
                continue;
            };
            let Some(part) = assets.player.get(layer) else {
                continue;
            };
            // EquipmentLayerRenderer.renderLayers: NO_OVERLAY, the shader
            // glint (`renderShaderGlint = hasFoil && !hasTrim`) on the first
            // layer, and on the trim layer when `stack.hasFoil()`.
            let item_glint = self
                .res
                .items()
                .enchantments
                .props
                .get(item)
                .and_then(|p| p.glint);
            let foil = stack.is_some_and(|s| s.has_foil(item_glint));
            let want_glint = foil && show_glint && !shown.hides(worn_slot, Drawn::Glint);
            let has_trim =
                stack.is_some_and(|s| s.extra.as_ref().and_then(|e| e.trim.as_ref()).is_some());
            let (overlay, trim_overlay) =
                horizon_client::mobs::render::armor_glint_overlays(want_glint, has_trim);
            // Every layer of the asset, the leather overlay too, then the
            // trim layer over the armour.
            let cit = stack.and_then(|s| self.cit_worn_rule(Kind::Armor, s));
            let mut drew_glint = false;
            if show_base {
                for (i, (texture, undyed)) in layers.iter().enumerate() {
                    let Some(uv) = self.armor_layer_rect(cit, &asset, kind, texture) else {
                        continue;
                    };
                    let first = if i == 0 { overlay } else { 0 };
                    let color = layer_color(*undyed, stack);
                    if color == 0 {
                        continue;
                    }
                    let shown_layer = horizon_client::mobs::render::shown_draw(
                        &shown,
                        worn_slot,
                        Drawn::Base,
                        color,
                        first,
                    );
                    let Some((color, first)) = shown_layer else {
                        continue;
                    };
                    if first == horizon_client::mobs::render::ARMOR_GLINT {
                        drew_glint = true;
                    }
                    out.push((part, uv, color, first, false));
                    // The layer's OptiFine emissive overlay, full bright without the glint.
                    if let Some(g) = emissive
                        .overlay(texture)
                        .and_then(|e| self.gui.atlas.sprites.get(e))
                    {
                        out.push((part, [g.u0, g.v0, g.u1, g.v1], color, 0, true));
                    }
                }
            }
            if show_trim
                && let Some(r) = stack
                    .and_then(|s| assets.trim_texture(&asset, kind, s))
                    .and_then(|t| self.gui.atlas.sprites.get(&t.sprite()))
                && let Some((color, trim_overlay)) = horizon_client::mobs::render::shown_draw(
                    &shown,
                    worn_slot,
                    Drawn::Trim,
                    0xFFFF_FFFF,
                    trim_overlay,
                )
            {
                if trim_overlay == horizon_client::mobs::render::ARMOR_GLINT {
                    drew_glint = true;
                }
                out.push((part, [r.u0, r.v0, r.u1, r.v1], color, trim_overlay, false));
            }
            if want_glint
                && !drew_glint
                && let Some((uv, color)) = layers.iter().find_map(|(texture, undyed)| {
                    let uv = self.armor_layer_rect(cit, &asset, kind, texture)?;
                    let color = layer_color(*undyed, stack);
                    (color != 0).then_some((uv, color))
                })
            {
                out.push((
                    part,
                    uv,
                    color,
                    horizon_client::mobs::render::ARMOR_GLINT_ONLY,
                    false,
                ));
            }
        }
        out
    }
    /// `PalettedTextureManager.getOrPrepare` for the trims drawn this frame
    /// (the player's armour and the armour stands'): each generated texture
    /// goes into an atlas trim slot, a free one, else the least recently
    /// drawn. Reuse the completed preparation while the requests and atlas stay the same.
    pub(super) fn prepare_trims(&mut self) {
        // What mods' appearances drew with a trim last frame.
        let appearance_trims = horizon_client::mobs::render::take_appearance_trims();
        let assets = &self.armor_stand_assets;
        let items = self.items();
        let mut wanted: Vec<TrimTexture> = Vec::new();
        let guests = self.lan.iter().flat_map(|host| host.hub.guests.iter());
        // Keep only actual trims. Spawned gear may store its trim separately
        // from the stack, so resolve that overlay before looking up the sprite.
        // Carry the slot with it instead of allocating four placeholders per mob.
        use horizon_client::mobs::{finalize, gear};
        use horizon_items::equipment::ARMOR;
        let layers = ["helmet", "chestplate", "leggings", "boots"];
        let mut mob_trims = Vec::new();
        for m in &self.mobs {
            if m.extra.equipment.is_empty() || m.is_baby() {
                continue;
            }
            for (slot, layer) in ARMOR.into_iter().zip(layers) {
                let Some(stack) = m.extra.slot_stack(slot) else {
                    continue;
                };
                if (stack.extra.as_ref().is_some_and(|e| e.trim.is_some())
                    || gear::gear(m).is_some_and(|g| g.trims[finalize::gear_slot(slot)].is_some()))
                    && let Some(stack) = finalize::item_stack(m, slot)
                {
                    mob_trims.push((stack, layer));
                }
            }
        }
        let stacks = self
            .armor
            .iter()
            .chain(guests.flat_map(|g| g.armor.iter()))
            .map(Option::as_ref)
            .zip(layers.into_iter().cycle())
            .chain(mob_trims.iter().map(|(stack, layer)| (Some(stack), *layer)))
            .chain(self.armor_stands.iter().flat_map(|a| {
                ARMOR
                    .map(|slot| a.equipment[slot].as_ref())
                    .into_iter()
                    .zip(layers)
            }));
        // The smithing screen's preview stand wears the result slot's item.
        let preview = self
            .station
            .as_ref()
            .filter(|s| s.kind == super::stations::Kind::Smithing)
            .and_then(|s| s.result.as_ref())
            .map(|stack| {
                let equip = items.get(&stack.item).and_then(|i| i.equip_slot.as_deref());
                let layer = match preview_slot(equip) {
                    2 => "boots",
                    3 => "leggings",
                    4 => "chestplate",
                    5 => "helmet",
                    _ => "",
                };
                (Some(stack), layer)
            });
        let replaced = appearance_trims
            .iter()
            .map(|(stack, legs)| (Some(stack), if *legs { "leggings" } else { "" }));
        for (stack, layer) in stacks.chain(preview).chain(replaced) {
            // Only a trimmed stack needs a sprite: asking any other for its asset decoded
            // its components every frame.
            let Some(stack) = stack.filter(|s| s.extra.as_ref().is_some_and(|e| e.trim.is_some()))
            else {
                continue;
            };
            let Some(asset) =
                horizon_client::item_sync::equippable(stack, items).and_then(|e| e.asset_id)
            else {
                continue;
            };
            let kind = if layer == "leggings" {
                "humanoid_leggings"
            } else {
                "humanoid"
            };
            if let Some(t) = assets.trim_texture(&asset, kind, stack)
                && !wanted.contains(&t)
            {
                wanted.push(t);
            }
        }
        self.trim_slots.prepare(
            wanted,
            &assets.root,
            &mut self.gui.atlas,
            &mut self.map_patches,
        );
    }
    /// An armor stand is living too: its `minecraft:scale` attribute sizes its box and its
    /// model, and its `minecraft:camera_distance` holds a detached view off it. False when
    /// `id` is no armor stand.
    pub(super) fn armor_stand_attributes(
        &mut self,
        id: u32,
        scale: Option<f64>,
        camera_distance: Option<f64>,
    ) -> bool {
        let Some(stand) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        if let Some(scale) = scale {
            stand.scale = scale as f32;
        }
        if let Some(distance) = camera_distance {
            stand.camera_distance = distance;
        }
        true
    }

    /// `ArmorStandItem.useOn`.
    /// `ArmorStandItem.useOn` up to its `FAIL`s, which a client checks too:
    /// not on a bottom face, and nothing in the new stand's box. The block it
    /// stands in and the stand.
    pub(super) fn armor_stand_spawn(
        &self,
        hit: &super::Hit,
        stack: &ItemStack,
    ) -> Option<([i32; 3], ArmorStand)> {
        if hit.face == [0, -1, 0] {
            return None;
        }
        // BlockPlaceContext: a replaceable clicked block is replaced.
        let clicked = self
            .res
            .facts()
            .get(self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]));
        let pos = if clicked.replaceable {
            hit.pos
        } else {
            std::array::from_fn(|i| hit.pos[i] + hit.face[i])
        };
        let foot = Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        );
        let yaw =
            (((self.yaw - 180.0 + 180.0).rem_euclid(360.0) - 180.0 + 22.5) / 45.0).floor() * 45.0;
        let mut stand = ArmorStand::new(self.next_entity + 1, foot, yaw);
        // Entity.applyImplicitComponents: a name from an anvil names the stand.
        if let Some(name) = stack.custom_name() {
            stand.custom_name = Some(horizon_client::text::Text::literal(name));
        }
        let b = stand.bounds();
        // Touching the floor is not a collision.
        let (lo, hi) = (b.min_position(), b.max_position());
        let e = 1.0e-7;
        let bounds = Aabb::new(
            Vec3::new(lo.x + e, lo.y + e, lo.z + e),
            Vec3::new(hi.x - e, hi.y - e, hi.z - e),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        // `level.getEntities(null, box).isEmpty()`: no entity in it, the player included.
        if !scene.unobstructed(bounds).unwrap_or(false) || self.entity_in(b) {
            return None;
        }
        Some((pos, stand))
    }
    /// `ArmorStandItem.useOn`: a stand where it fits. Under a block, or where anything is in
    /// the way, is its FAIL, which ends the click, so the off hand gets no turn.
    pub(super) fn place_armor_stand(&mut self, hit: &super::Hit, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:armor_stand" {
            return false;
        }
        let Some((pos, mut stand)) = self.armor_stand_spawn(hit, stack) else {
            self.use_failed = true;
            return true;
        };
        // EntityType.create(.., tryMoveDown, movedUp): the new stand falls onto what is under it,
        // up to two blocks (a bottom slab, the block under replaced grass).
        let drop = self.drop_offset_from(0.5, 1.975, (pos[0], pos[1], pos[2]), true);
        stand.position.y = f64::from(pos[1]) + drop;
        stand.previous = stand.position;
        // `EntityType.createDefaultStackConfig`: the item's `custom_data`, then its
        // `entity_data` merged over the stand; `ArmorStandItem.useOn` then snaps it
        // to the placement yaw with pitch 0.
        let own = horizon_client::entity_nbt::armor_stand_to_nbt(&stand, [0; 4], None);
        let mut raw = horizon_client::block_entity_item::stack_configured_entity_by(
            stack,
            world_items!(self).get(&stack.item),
            "minecraft:armor_stand",
            &own,
            false,
        );
        if let Some(mut loaded) = horizon_client::entity_nbt::armor_stand_from_nbt(&raw, stand.id) {
            loaded.first_tick = stand.first_tick;
            loaded.yaw = stand.yaw;
            loaded.previous_yaw = stand.previous_yaw;
            loaded.pitch = 0.0;
            loaded.previous_pitch = 0.0;
            loaded.previous = loaded.position;
            stand = loaded;
        }
        if let horizon_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        // The item's `entity_data` is a compound `Entity.load` reads, `Tags` included.
        Self::normalize_loaded_tags(&mut raw);
        self.persist.raw.insert(stand.id, raw);
        let foot = stand.position;
        // EntityType.create's spawn yaw, `level.getRandom().nextFloat() * 360`, before
        // ArmorStandItem.useOn turns the stand to face the player.
        self.world.random.next_float();
        self.next_entity += 1;
        let (_, uuid) = horizon_client::mobs::living_random();
        self.persist.uuids.insert(stand.id, uuid);
        // ArmorStandItem.useOn: `level.playSound(null, stand, ARMOR_STAND_PLACE,
        // SoundSource.BLOCKS, 0.75, 0.8)`, not the stand's own NEUTRAL.
        self.audio.play_on(
            mod_api::SoundSource::Blocks.index(),
            "minecraft:entity.armor_stand.place",
            Some([foot.x, foot.y, foot.z]),
            0.75,
            0.8,
        );
        // ArmorStandItem.useOn: the stand's ENTITY_PLACE, by the player.
        let ctx = self.player_context(None);
        self.post_game_event("minecraft:entity_place", [foot.x, foot.y, foot.z], ctx);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        self.armor_stands.push(stand);
        if !self.creative {
            self.consume_held_for_transfer();
        }
        // ItemStack.useOn counts the use.
        self.award_stat("used", &stack.item, 1);
        // ArmorStandItem.useOn returns SUCCESS: the hand swings.
        self.swing_arm();
        true
    }
    /// The armor stand under the crosshair, its distance and the hit point.
    pub(super) fn armor_stand_hit(&self) -> Option<(usize, f64, [f64; 3])> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64, [f64; 3])> = None;
        let in_chain = self.camera_chain();
        for (i, a) in self.armor_stands.iter().enumerate() {
            // Minecraft.pick never hits the camera entity or its vehicle chain.
            if a.marker || in_chain(a.id) {
                continue;
            }
            let b = self.client_armor_stand_bounds(a);
            let (lo, hi) = (b.min_position(), b.max_position());
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for k in 0..3 {
                if dir[k].abs() < 1e-9 {
                    hit &= eye[k] >= lo[k] && eye[k] <= hi[k];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[k] - eye[k]) / dir[k], (hi[k] - eye[k]) / dir[k]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((i, t0, std::array::from_fn(|k| eye[k] + dir[k] * t0)));
            }
        }
        best
    }
    /// `LivingEntity.getEquipmentSlotForItem` through `ArmorStand.canUseSlot`:
    /// an equippable slot the stand has disabled is replaced by MAINHAND, so
    /// e.g. a helmet for a head-locked stand goes in its hand.
    fn equipment_slot(&self, stack: &ItemStack) -> usize {
        stand_slot(self.res.items(), stack)
    }
    /// `ArmorStand.interact` for the stand under the crosshair, or for the
    /// stand a guest's interact packet named (its client's click point).
    pub(super) fn interact_armor_stand(&mut self, target: Option<InteractTarget>) -> bool {
        let Some((mut i, d, point)) = (match target {
            // interactAt gets the packet's location, measured from the stand's
            // position, so getClickedSlot reads the height the client clicked.
            Some(t) => Self::named_entity(&self.armor_stands, t.id, |a| a.id).map(|i| {
                let p = self.armor_stands[i].position;
                (
                    i,
                    0.0,
                    [
                        p.x + t.location[0],
                        p.y + t.location[1],
                        p.z + t.location[2],
                    ],
                )
            }),
            None => self.armor_stand_hit(),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none() && !self.before_block(d) {
            return false;
        }
        let held = self.held().cloned();
        if let Some(stack) = held.as_ref().filter(|h| &*h.item == "minecraft:name_tag") {
            let stand = &mut self.armor_stands[i];
            let alive = stand.health > 0.0;
            if !stand.name_with_tag(stack) {
                return false;
            }
            let id = stand.id;
            let at = [stand.position.x, stand.position.y, stand.position.z];
            let name = stand.custom_name.as_ref().map(|name| name.plain());
            if alive {
                // `Player.interactOn` gives a creative player the count back.
                self.consume_held_for_transfer();
                if let (Some(player), Some(player_name), Some(name)) =
                    (self.lan_acting_uuid, self.lan_acting_name.clone(), name)
                {
                    self.native_player_name_entity(player, &player_name, id, &name);
                }
            }
            // `Player.interactOn`: the tag consumed the use, so the stand
            // posts `gameEvent(GameEvent.ENTITY_INTERACT)` from the player,
            // alive or not (`NameTagItem` succeeds either way).
            let ctx = self.who_context(Some(Who::Player), None);
            self.post_game_event("minecraft:entity_interact", at, ctx);
            self.swing_arm();
            return true;
        }
        let a = &self.armor_stands[i];
        let slot = match &held {
            Some(h) => {
                let slot = usable_equipment_slot(a, self.equipment_slot(h));
                // ArmorStand.interact: a disabled slot, or a hand without
                // arms, is FAIL.
                if a.is_disabled(slot) {
                    return true;
                }
                slot
            }
            None => {
                // getClickedSlot by the height of the click.
                let y = (point[1] - a.position.y) / if a.small { 0.5 } else { 1.0 };
                let has = |s: usize| a.equipment[s].is_some();
                let small = a.small;
                if y >= 0.1 && y < 0.1 + if small { 0.8 } else { 0.45 } && has(2) {
                    2
                } else if y >= 0.9 + if small { 0.3 } else { 0.0 }
                    && y < 0.9 + if small { 1.0 } else { 0.7 }
                    && has(4)
                {
                    4
                } else if y >= 0.4 && y < 0.4 + if small { 1.0 } else { 0.8 } && has(3) {
                    3
                } else if y >= 1.6 && has(5) {
                    5
                } else if !has(0) && has(1) {
                    1
                } else {
                    0
                }
            }
        };
        // An empty hand takes from the main hand when the clicked slot is
        // disabled (`isDisabled(clickedSlot) ? slot : clickedSlot`).
        let slot = if held.is_none() && a.is_disabled(slot) {
            0
        } else {
            slot
        };
        // ArmorStand.swapItem: taking from a filled slot or putting into an
        // empty one can be disabled; the click then passes.
        if a.swap_locked(slot) {
            return false;
        }
        let current = self.armor_stands[i].equipment[slot].clone();
        if held.is_none() && current.is_none() {
            return false;
        }
        // Quarantine keeps a held stack on the stand, as it refuses a click on its slot.
        if (current.as_ref()).is_some_and(|stack| self.quarantine_holds(stack)) {
            return true;
        }
        // A server's mods hear the swap before it happens, and may stop it.
        // A stack of several on an occupied slot goes nowhere (below).
        let moves = held
            .as_ref()
            .is_none_or(|h| h.count <= 1 || current.is_none());
        if moves
            && target.is_some()
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            let stand = self.armor_stands[i].id as i32;
            let slot_name = ["mainhand", "offhand", "feet", "legs", "chest", "head"][slot];
            let mut cancel = false;
            self.native_armor_stand_manipulate(player, &name, stand, slot_name, &mut cancel);
            if cancel {
                return true;
            }
            // The hook had `&mut self`: find the stand again by id and check
            // the slot and the held stack are still what the swap was worked
            // out from.
            let Some(now) = self.armor_stands.iter().position(|a| a.id as i32 == stand) else {
                return true;
            };
            i = now;
            let key = |s: &Option<ItemStack>| s.as_ref().map(|s| (s.item.clone(), s.count));
            if key(&self.armor_stands[i].equipment[slot]) != key(&current)
                || key(&self.held().cloned()) != key(&held)
                || self.armor_stands[i].swap_locked(slot)
            {
                return true;
            }
        }
        // What the swap moves, for `armor_stand_manipulated`.
        let heard = moves
            && target.is_some()
            && mod_api::__private::listened(mod_api::HookId::ArmorStandManipulated);
        let moved = heard.then(|| {
            let placed = held.as_ref().map(|h| ItemStack {
                count: 1,
                ..h.clone()
            });
            let taken = match &held {
                // A copy goes on, the stack stays; nothing comes off an empty slot.
                Some(_) if self.creative && current.is_none() => None,
                _ => current.clone(),
            };
            (placed, taken)
        });
        // ArmorStand.swapItem.
        match held {
            // A player with infinite materials puts a copy of one on an empty
            // slot and keeps the stack.
            Some(h) if self.creative && current.is_none() => {
                self.armor_stands[i].equipment[slot] = Some(ItemStack {
                    count: 1,
                    stack_id: horizon_core::provenance::StackId::NONE,
                    ..h
                });
            }
            Some(h) if h.count > 1 => {
                if current.is_some() {
                    return true;
                }
                self.armor_stands[i].equipment[slot] = Some(Self::one_of(&h));
                *self.held_mut() = Some(ItemStack {
                    count: h.count - 1,
                    ..h
                });
            }
            h => {
                self.armor_stands[i].equipment[slot] = h;
                *self.held_mut() = current;
            }
        }
        let p = self.armor_stands[i].position;
        self.world
            .modified
            .insert(((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4));
        if let Some((placed, taken)) = moved
            && let Some(player) = self.lan_acting_uuid
        {
            let stand = self.armor_stands[i].id as i32;
            let slot_name = ["mainhand", "offhand", "feet", "legs", "chest", "head"][slot];
            let hand = match self.hand {
                horizon_client::first_person::Hand::Main => "main_hand",
                horizon_client::first_person::Hand::Off => "off_hand",
            };
            self.native_armor_stand_manipulated(
                player,
                stand,
                slot_name,
                hand,
                placed.as_ref(),
                taken.as_ref(),
            );
        }
        self.swing_arm();
        true
    }
    /// `ArmorStand.hurtServer` from a player attack.
    pub(super) fn attack_armor_stand(&mut self) -> bool {
        let Some((i, d, _)) = self.armor_stand_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_armor_stand(i)
    }

    pub(super) fn strike_armor_stand(&mut self, i: usize) -> bool {
        // Quarantine keeps a held stack on the stand, which a second punch would break.
        let mut worn = self.armor_stands[i].equipment.iter().flatten();
        if worn.any(|stack| self.quarantine_holds(stack)) {
            return true;
        }
        // ArmorStand.skipAttackInteraction: `mayInteract` at its block refuses
        // the hit before any damage is worked out (so before its RNG draws).
        let at = self.armor_stands[i].position;
        if !self.may_interact_at(BlockPos::new(
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        )) {
            return true;
        }
        let ((_, scale, crit, magic), admitted) = self.melee_damage_with_admission(
            "minecraft:armor_stand",
            true,
            Some(self.armor_stands[i].id),
        );
        let sweep = self.sweep_before_hit("minecraft:armor_stand", crit);
        let hurt = self.hit_armor_stand(i, |g, area, id| {
            let knockback = if admitted {
                g.extra_knockback("minecraft:armor_stand", Some([at.x, at.y, at.z]), scale)
                    .0
            } else {
                0.0
            };
            g.attack_effects(
                area,
                sweep,
                Some(id as i32),
                crit,
                super::mace::Spared::Stand(id),
                magic.then_some(id as i32),
            );
            if admitted {
                g.set_player_hurt_target(Some(id));
            }
            g.special_attack_slowdown(knockback);
        });
        // Player.onAttack: the hit starts the attack strength again, hurt or
        // not (skipAttackInteraction only asks mayInteract).
        self.attack_ticks = 0;
        if hurt {
            if admitted {
                self.special_attack_exhaustion();
            }
            self.swing_arm();
        }
        hurt
    }
    /// A player's attack on the stand `i` once it is picked: the stand's own
    /// hurt, `before_weapon` (the attack's sounds and particles, given the
    /// stand's box and id) and `Player.itemAttackInteraction`, which treats
    /// the stand as a living target: the held weapon's hit and post-attack
    /// effects.
    pub(super) fn hit_armor_stand(
        &mut self,
        i: usize,
        before_weapon: impl FnOnce(&mut Self, Aabb, u32),
    ) -> bool {
        // The stand's box, id and place, before the hit may remove it.
        let (area, id) = (self.armor_stands[i].bounds(), self.armor_stands[i].id);
        let (center, on_ground) = (
            self.armor_stands[i].position,
            self.armor_stands[i].on_ground,
        );
        let hurt = self.punch_armor_stand(i);
        if hurt {
            before_weapon(self, area, id);
            self.weapon_hit_stand(id, center, on_ground);
        }
        hurt
    }
    /// `ArmorStand.showBreakingParticles`: ten oak plank crumbs from the box,
    /// spread by a quarter of its width and height, sent like `sendParticles`.
    fn show_breaking_particles(&mut self, at: [f64; 3], width: f64, height: f64) {
        let Some(state) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_planks")
        else {
            return;
        };
        let block = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        let Some((sprite, tint)) = self.particle_sprite(state, block) else {
            return;
        };
        let options = horizon_client::particles::ParticleOptions::block(
            horizon_client::particles::ParticleType::Block,
            sprite,
            tint,
        );
        // Entity.getY(2/3): the box's height is scaled by 2/3 from the feet.
        let centre = [at[0], at[1] + height * (2.0 / 3.0), at[2]];
        let spread = [width / 4.0, height / 4.0, width / 4.0];
        self.particles
            .send_particles(&options, centre, spread, 0.05, 10);
        self.lan_level_particles(&options, centre, spread, 0.05, 10, Some(state));
    }
    /// `ArmorStand.hurtServer` for a player's attack (also a sweep's): a
    /// player who may not build is refused, a creative player breaks it,
    /// otherwise the first hit wobbles it and a second within five ticks
    /// breaks it.
    pub(super) fn punch_armor_stand(&mut self, i: usize) -> bool {
        // `Entity.isInvulnerableTo` before ArmorStand's own branches (arismoko/horizon#916):
        // the saved flag or window refuses the hit — past only for
        // #bypasses_invulnerability damage and a creative player's hit
        // (`DamageSource.isCreativePlayer`).
        let id = self.armor_stands[i].id;
        let attacker = self.own_entity_id();
        let vanilla = self.saved_refuses_damage(id, "minecraft:player_attack", self.creative);
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
        };
        if super::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::ArmorStand(id as i32, source),
            vanilla,
        ) {
            return false;
        }
        // ArmorStand.hurtServer, after isInvulnerableTo: an invisible or
        // marker stand refuses the hit before any creative break or wobble:
        // no sound, no wobble, no drops.
        if self.armor_stands[i].invisible || self.armor_stands[i].marker {
            return false;
        }
        // `player_attack` is in `#can_break_armor_stand`, so the next branch
        // asks the attacker's `Abilities.mayBuild`: an adventure player's hit
        // is refused before the creative break or the wobble.
        if !self.may_build() {
            return false;
        }
        self.break_armor_stand_by_hit(
            i,
            self.creative,
            false,
            Some(super::commands::Target::Player),
        )
    }
    /// `ArmorStand.handleEntityEvent` 32 on a client: the hit sound, played
    /// locally on the stand's source (`NEUTRAL`, 0.3, 1.0), and `lastHit` set
    /// to the level's game time, which starts `ArmorStandRenderer`'s wobble.
    pub(super) fn armor_stand_hit_event(&mut self, id: u32) {
        let time = self.world.game_time;
        let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
            return;
        };
        a.last_hit = time;
        let at = [a.position.x, a.position.y, a.position.z];
        // `Level.playLocalSound`: heard on this client.
        self.audio.play_on(
            horizon_client::sound_engine::NEUTRAL,
            "minecraft:entity.armor_stand.hit",
            Some(at),
            0.3,
            1.0,
        );
    }
    /// The end of `ArmorStand.hurtServer` for a source in
    /// `#can_break_armor_stand` or `#always_kills_armor_stands`, which returns
    /// true: a creative causing player breaks the stand at once; otherwise the
    /// first hit (`always_kills` skips it) wobbles it and posts `entity_damage`,
    /// and a second hit within five ticks breaks it (`brokenByPlayer`). `by` is
    /// the causing entity the game events are attributed to.
    fn break_armor_stand_by_hit(
        &mut self,
        i: usize,
        creative: bool,
        always_kills: bool,
        by: Option<super::commands::Target>,
    ) -> bool {
        let id = self.armor_stands[i].id;
        self.stand_damaged(id, "minecraft:player_attack", self.own_entity_id() as u32);
        // A damage listener may have removed this or another stand: find it again.
        let Some(i) = self.armor_stands.iter().position(|a| a.id == id) else {
            return true;
        };
        let time = self.world.game_time;
        let at = self.armor_stands[i].position;
        let at = [at.x, at.y, at.z];
        if creative {
            let (width, height) = stand_box(&self.armor_stands[i]);
            self.armor_stands.remove(i);
            self.audio
                .play("minecraft:entity.armor_stand.break", Some(at), 1.0, 1.0);
            self.show_breaking_particles(at, f64::from(width), f64::from(height));
            // ArmorStand.kill(level, the causing entity).
            self.stand_game_event("minecraft:entity_die", at, by);
            return true;
        }
        if time - self.armor_stands[i].last_hit > 5 && !always_kills {
            // First hit: `broadcastEntityEvent(this, 32)`, whose clients play
            // the hit sound and wobble the stand (`handleEntityEvent`); the
            // server plays no sound itself. Then
            // gameEvent(ENTITY_DAMAGE, the causing entity).
            let id = self.armor_stands[i].id as i32;
            self.lan_entity_event(id, ARMOR_STAND_HIT_EVENT, at);
            self.stand_game_event("minecraft:entity_damage", at, by);
            self.armor_stands[i].last_hit = time;
            return true;
        }
        // brokenByPlayer: the stand item, with the stand's name, pops at its
        // block, then brokenByAnything: the sound, the loot table and the
        // equipment above its block; then the particles and the kill.
        let a = self.armor_stands.remove(i);
        let (width, height) = stand_box(&a);
        let mut stand = ItemStack::new("minecraft:armor_stand", 1);
        if let Some(name) = &a.custom_name {
            stand.data_mut().custom_name =
                Some(horizon_client::scoreboard::component_tag(&name.component()));
        }
        let block = [
            a.position.x.floor() as i32,
            a.position.y.floor() as i32,
            a.position.z.floor() as i32,
        ];
        self.pop_resource(block, stand);
        self.audio
            .play("minecraft:entity.armor_stand.break", Some(at), 1.0, 1.0);
        self.armor_stand_death_drops(&a, "minecraft:player_attack", self.own_entity_id() as u32);
        let (above, drops) = broken_armor_stand_equipment(a, &world_stations!(self).enchantments);
        for stack in drops {
            self.pop_resource(above, stack);
        }
        self.show_breaking_particles(at, f64::from(width), f64::from(height));
        self.stand_game_event("minecraft:entity_die", at, by);
        true
    }
    /// `Entity.gameEvent(event, attributedTo)` for a stand at `at`: the
    /// causing player (a LAN guest too) or mob, else the stand itself (which
    /// no listener tells apart from none).
    fn stand_game_event(
        &mut self,
        event: &'static str,
        at: [f64; 3],
        by: Option<super::commands::Target>,
    ) {
        self.entity_event_by(event, at, by);
    }
    #[allow(dead_code)]
    pub(super) fn tick_armor_stands(&mut self) -> Result<()> {
        self.tick_armor_stands_if(|_| true).map(|_| ())
    }
    /// Ticks, in list order, the stands `take` accepts, sharing one obstacle
    /// grid and rest-key answer across the pass (`StandTickPass`), and
    /// returns the ids of the stands the pass moved. `tick_world` splits the
    /// stands by [`Self::late_armor_stand_joins`]: a stand an earlier shulker
    /// can reach ticks after the mobs, so the shulker's lid push lands before
    /// it travels, as in vanilla's join-order tick; the rest tick before the
    /// mobs, ahead of a later shulker's push.
    pub(super) fn tick_armor_stands_if(
        &mut self,
        mut take: impl FnMut(&ArmorStand) -> bool,
    ) -> Result<Vec<u32>> {
        self.native_armor_stand_sizes();
        // `LivingEntity.getDefaultGravity` reads the gravity attribute: a
        // stand whose saved gravity no map holds yet builds its map before
        // any stand falls, so its first tick already reads it.
        self.build_stand_gravity_maps();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        // `EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS`: a datapack can add the
        // stand's type, and tag reloads apply to stands already placed.
        let powder_snow_walkable = self
            .entity_type_tags()
            .get("minecraft:powder_snow_walkable_mobs")
            .is_some_and(|members| members.contains("minecraft:armor_stand"));
        let mut pass = StandTickPass {
            obstacles: None,
            nearby: Vec::new(),
            obstacle_free: None,
            dead: Vec::new(),
            expired: Vec::new(),
            moved: Vec::new(),
            powder_snow_walkable,
        };
        let ids: Vec<u32> = self.armor_stands.iter().map(|a| a.id).collect();
        let mut hint = 0;
        for id in ids {
            let Some(i) = (if self.armor_stands.get(hint).is_some_and(|a| a.id == id) {
                Some(hint)
            } else {
                self.armor_stands.iter().position(|a| a.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            if !take(&self.armor_stands[i]) {
                continue;
            }
            self.tick_one_armor_stand(i, &mut pass, &ticking, &mut round)?;
        }
        // By id: a damage listener run for an earlier death may have removed a stand.
        for (id, damage_type) in pass.dead {
            if let Some(i) = self.armor_stands.iter().position(|a| a.id == id) {
                self.break_armor_stand_by_anything(i, damage_type, 0);
            }
        }
        // `LivingEntity.tickDeath` at 20: broadcast 60 (the poof) and
        // discard, no drops.
        for id in pass.expired {
            if let Some(i) = self.armor_stands.iter().position(|a| a.id == id) {
                let a = self.armor_stands.remove(i);
                let (width, height) = stand_box(&a);
                let at = [a.position.x, a.position.y, a.position.z];
                self.lan_entity_event(id as i32, 60, at);
                self.death_poof(at, f64::from(width), f64::from(height));
                let block = [a.position.x.floor() as i32, a.position.z.floor() as i32];
                self.world.mark_dirty((block[0] >> 4, block[1] >> 4));
            }
        }
        Ok(pass.moved)
    }
    /// The joins of the stands `tick_world` ticks after the mobs: a stand an
    /// earlier-joined shulker can reach with its shell or sweeping lid
    /// (`shulker::lid_reach` meets its box), so that shulker's push lands
    /// before it travels, as in vanilla's join-order tick. A stand none of
    /// the earlier shulkers reaches — ones joined after it, or a distant one
    /// that happened to join first — ticks before the mobs, ahead of a later
    /// shulker's push.
    ///
    /// The box tested is the stand's swept box for this tick's travel, not
    /// only its start-of-tick box: `travel` moves it by its velocity
    /// (`tick_move_looking`; gravity settles after the move, in
    /// `tick_settle`, so it moves nothing this tick), and the fluid current
    /// added before travel (`push_by_fluid`) is at most 0.014 a tick on an
    /// axis, which the inflate covers. A marker or `NoGravity` stand does
    /// not travel, so its box alone is tested. A stand starting outside the
    /// reach but travelling into it must still tick late: ticked early, it
    /// would move into the lid's way before the shulker ticks and take the
    /// push that tick, where vanilla ticks the earlier shulker first,
    /// seeing the start box, and pushes nothing.
    pub(super) fn late_armor_stand_joins(&self) -> HashSet<horizon_client::join_seq::JoinSeq> {
        let reaches: Vec<(horizon_client::join_seq::JoinSeq, Aabb)> = self
            .mobs
            .iter()
            .filter(|m| m.species() == Species::Shulker)
            .map(|m| (m.join, horizon_client::mobs::shulker::lid_reach(m)))
            .collect();
        if reaches.is_empty() {
            return HashSet::new();
        }
        self.armor_stands
            .iter()
            .filter(|a| {
                let step = if a.marker || a.no_gravity {
                    Vec3::ZERO
                } else {
                    a.velocity
                };
                let swept = a
                    .bounds()
                    .expand_towards(step)
                    .inflate(Vec3::new(0.014, 0.014, 0.014));
                reaches
                    .iter()
                    .any(|&(join, reach)| join < a.join && reach.intersects(swept))
            })
            .map(|a| a.join)
            .collect()
    }
    /// One stand's tick (`tick_armor_stands_if`'s loop body), over the pass's
    /// shared grid and scratch.
    fn tick_one_armor_stand(
        &mut self,
        i: usize,
        pass: &mut StandTickPass,
        ticking: &impl Fn(i32, i32) -> bool,
        round: &mut crate::game::native_ticks::TickRound,
    ) -> Result<()> {
        // Written only if it changes: a `&mut` is a touch (sync_dirty), and
        // assigning before the skip paths below would rebuild every resting
        // stand's network state each tick.
        if self.armor_stands[i].powder_snow_walkable != pass.powder_snow_walkable {
            self.armor_stands[i].powder_snow_walkable = pass.powder_snow_walkable;
        }
        let at = self.armor_stands[i].position;
        if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
            // Written only if it changes: a `&mut` is a touch, and a stand out of range that
            // rests does not need to be told again.
            if self.armor_stands[i].previous != at
                || self.armor_stands[i].previous_yaw != self.armor_stands[i].yaw
            {
                self.armor_stands[i].previous = at;
                self.armor_stands[i].previous_yaw = self.armor_stands[i].yaw;
            }
            return Ok(());
        }
        // `Entity.rideTick`: a passenger ticks from rest, then its vehicle
        // seats it (`position_riders`). Before the mods hear of the tick: a
        // velocity they set in it counts.
        // A stand whose vehicle is gone rides nothing (`ServerLevel.tick`).
        let id = self.armor_stands[i].id;
        let vehicle = self.armor_stands[i].vehicle;
        let riding = vehicle.is_some_and(|v| self.passenger_object_present(v));
        if riding && self.armor_stands[i].velocity != Vec3::ZERO {
            self.armor_stands[i].velocity = Vec3::ZERO;
        }
        let ticks = self.native_tick_pre_one(round, id, "minecraft:armor_stand");
        // The Pre hook had `&mut self` and may have added or moved an
        // obstacle: the pass's grid and rest answer predate it, so drop
        // both and let this stand rebuild them. No listener, no callback,
        // no drop: the pass keeps sharing its grid.
        if round.listening() {
            pass.obstacles = None;
            pass.obstacle_free = None;
        }
        if !ticks {
            return Ok(());
        }
        // The hook had `&mut self`: find the stand again by id.
        let Some(i) = (if self.armor_stands.get(i).is_some_and(|a| a.id == id) {
            Some(i)
        } else {
            self.armor_stands.iter().position(|a| a.id == id)
        }) else {
            return Ok(());
        };
        // A Pre hook may have discarded this stand: removal is only
        // queued, so it is still listed. A discard promises no loot,
        // so skip its tick body and Post and leave it for the sweep.
        if self
            .persist
            .removals
            .contains(&super::commands::Target::Stand(id))
        {
            return Ok(());
        }
        #[cfg(feature = "state-digest")]
        self.trace_dispatch(&self.armor_stands[i], riding);
        // Advance the phase only for a live, uncanceled stand tick. This
        // counter alone does not change the stand's network state.
        self.armor_stands
            .update_quiet(i, |a| a.age = a.age.wrapping_add(1));
        // ArmorStand.tickHeadTurn: yBodyRotO = yRotO; yBodyRot = getYRot().
        let stand = &self.armor_stands[i];
        if stand.first_tick
            || stand.previous_body_yaw != stand.previous_yaw
            || stand.body_yaw != stand.yaw
            || stand.previous_head_yaw != stand.head_yaw
        {
            let stand = &mut self.armor_stands[i];
            stand.previous_body_yaw = stand.previous_yaw;
            stand.body_yaw = stand.yaw;
            stand.previous_head_yaw = stand.head_yaw;
            stand.first_tick = false;
        }
        // Entity.baseTick: the saved invulnerability window counts down
        // (arismoko/horizon#916).
        self.tick_saved_invulnerable_time(self.armor_stands[i].id);
        self.armor_stand_location_effects(i, false);
        // The living counters, in vanilla's order (`LivingEntity.baseTick`
        // over `Entity.baseTick`): air, then hurt time, then death.
        // (PortalCooldown counts down in the portal pass, which owns it.)
        // Each runs before the rest shortcut below, and `stand_rest_key`
        // refuses a stand any of them is still counting. The `&mut` is
        // taken only when a counter will change: an unconditional one
        // touches the stand every tick, and a resting stand whose network
        // state was already sent would be marked dirty again and again.
        let mut effect_sync_id: Option<u32> = None;
        let freezing_effect = self.armor_stands[i].has_effect("minecraft:freezing");
        let freezing_tick = if freezing_effect {
            let a = &self.armor_stands[i];
            let frozen = self
                .persist
                .raw
                .get(&a.id)
                .map_or(0, crate::game::boats::saved_ticks_frozen);
            frozen < horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE
                && self.stand_can_freeze(a)
        } else {
            false
        };
        {
            let a = &self.armor_stands[i];
            if (a.health > 0.0 && a.air_supply < 300)
                || a.hurt_time > 0
                || a.health <= 0.0
                || a.effects_will_tick()
                || freezing_tick
            {
                // The max health a healing effect clamps to this tick:
                // `LivingEntity.getMaxHealth()` off the stand's live map
                // (a health boost's permanent modifier included), the type's
                // 20 while the map has no max health instance.
                let max_health = if a.effects.is_empty() {
                    20.0
                } else {
                    a.live
                        .read(
                            &self.motion.attributes,
                            "minecraft:armor_stand",
                            "minecraft:max_health",
                            horizon_world::attribute_map::ValueKind::Computed,
                            Vec::new,
                        )
                        .map(|v| v as f32)
                        .unwrap_or(20.0)
                };
                let had_effects = !a.effects.is_empty();
                // A stand's content-mod effects tick before its own effect
                // tick (the mob path's mod arm): each is asked with the
                // count it enters the tick with (`age` when infinite), its
                // heal/hurt changes land on the stand, and a refused one is
                // marked spent for the tick below to drop.
                let mod_ticks: Vec<(usize, i32, i32, &'static str)> = a
                    .effects
                    .iter()
                    .filter(|e| {
                        horizon_client_core::potions::is_mod_effect(e.id)
                            && (e.duration == -1 || e.duration > 0)
                    })
                    .filter_map(|e| {
                        e.registry_index.map(|index| {
                            (
                                index,
                                if e.duration == -1 { a.age } else { e.duration },
                                e.amplifier,
                                e.id,
                            )
                        })
                    })
                    .collect();
                let stand_id = a.id;
                if !mod_ticks.is_empty() {
                    self.tick_stand_mod_effects(stand_id, &mod_ticks, max_health);
                }
                // A mod effect may have killed (and removed) this stand: find it again, and end its
                // tick when it is gone.
                let i = if self.armor_stands.get(i).is_some_and(|s| s.id == stand_id) {
                    i
                } else if let Some(at) = self.armor_stands.iter().position(|s| s.id == stand_id) {
                    at
                } else {
                    return Ok(());
                };
                // FreezingMobEffect applies before the duration counts down, even on
                // its last tick. Remember that increment for the block walk below.
                let a = &mut self.armor_stands[i];
                // Air below the max refills by 4 a tick (`increaseAirSupply`), in
                // water too: a stand is in `#can_breathe_under_water`, so it never
                // takes the drowning branch, and it holds no Breath of the Nautilus
                // effect, so the water branch's refill check passes either way.
                // Vanilla refills only while alive (`isAlive`); hurt and death
                // counting below run regardless.
                if a.health > 0.0 && a.air_supply < 300 {
                    a.air_supply = (a.air_supply + 4).min(300);
                }
                if a.hurt_time > 0 {
                    a.hurt_time -= 1;
                }
                // `LivingEntity.tickEffects` applies the stands' periodic
                // effects (regeneration and instant health heal it; the
                // hurting periodics are refused by its hurtServer) and
                // counts them down (and drops the spent ones).
                if a.effects_will_tick() {
                    a.tick_effects(max_health);
                }
                // `LivingEntity.baseTick` -> `tickDeath`: a stand at zero health
                // (loaded or merged so; damage breaks a stand at once instead)
                // counts its deathTime up and is discarded at 20, dropping nothing.
                // The removal waits for the pass end (`pass.expired`).
                if a.health <= 0.0 {
                    a.death_time += 1;
                    if a.death_time >= 20 {
                        pass.expired.push(a.id);
                        return Ok(());
                    }
                }
                if had_effects {
                    effect_sync_id = Some(a.id);
                }
            }
        }
        // `LivingEntity.onEffectsRemoved` / `onEffectUpdated` for what the
        // tick spent or promoted: the stand's effect attribute modifiers
        // follow its effects (the tick may have dropped or replaced one).
        if let Some(id) = effect_sync_id {
            self.sync_stand_effect_modifiers(id, None);
        }
        // LivingEntity.tick: detectEquipmentUpdates runs after baseTick and before aiStep, so
        // what a Pre hook put on counts for this move.
        self.collect_stand_equipment(i);
        // ArmorStand.travel: a marker or a NoGravity stand does not move.
        // The pass's grid holds the boxes that stop a stand's move (a
        // living shulker, a boat, a happy ghast held still), gathered at
        // the first stand that travels; mobs can ride it (`/ride`):
        // `isPassengerOfSameVehicle` leaves those riders out.
        let travels = !self.armor_stands[i].marker && !self.armor_stands[i].no_gravity;
        if travels && pass.obstacles.is_none() {
            pass.obstacles = Some(self.stand_entity_collisions());
        }
        // A stand whose last tick changed nothing, and whose surroundings are as they were,
        // changes nothing again: see `StandRestKey`.
        let rest_key = if freezing_effect {
            None
        } else {
            let free = *pass
                .obstacle_free
                .get_or_insert_with(|| !self.stand_obstacles_exist());
            self.stand_rest_key(i, free)
        };
        if !riding && rest_key.is_some() && rest_key == self.armor_stands[i].rest {
            {
                let a = &self.armor_stands[i];
                if a.previous != a.position || a.previous_yaw != a.yaw || !a.speed_instance {
                    let a = &mut self.armor_stands[i];
                    a.previous = a.position;
                    a.previous_yaw = a.yaw;
                    a.previous_pitch = a.pitch;
                    a.speed_instance = true;
                }
            }
            let a = &self.armor_stands[i];
            let (id, at) = (a.id, a.position);
            self.entity_section_step(id, [at.x, at.y, at.z], [at.x, at.y, at.z]);
            self.native_tick_post_one(round, id, "minecraft:armor_stand");
            // The Post hook had `&mut self` and may have added or moved an
            // obstacle: the next stand must not reuse the stale grid.
            if round.listening() {
                pass.obstacles = None;
                pass.obstacle_free = None;
            }
            return Ok(());
        }
        let dead_before = pass.dead.len();
        let mut loud = false;
        let a = &mut self.armor_stands[i];
        a.previous = a.position;
        a.previous_yaw = a.yaw;
        a.previous_pitch = a.pitch;
        // aiStep's freezing step (removeFrost) makes the speed instance.
        a.speed_instance = true;
        // LivingEntity.aiStep -> EntityEquipment.tick, before movement.
        let a = &mut self.armor_stands[i];
        super::inventory_tick::equipment_inventory_tick(
            &self.world,
            self.res.facts(),
            self.dim.id(),
            &mut a.equipment,
        );
        let (water_height, lava_height) =
            a.push_by_fluid(&self.world, &self.res.motion().fluids, &self.loop_context);
        let in_water = water_height > 0.0;
        let medium = horizon_client::entities::StandMedium::from_heights(water_height, lava_height);
        // `LivingEntity.aiStep` -> `updateFallFlying`, before travel: a
        // fall-flying stand that cannot glide (on the ground, a passenger,
        // levitating, or wearing no working glider) stops this tick.
        // It runs before the collider query below, so the planned delta
        // the query expands by is the one travel will move by.
        if a.fall_flying {
            let items = self.res.items();
            let glides = !a.on_ground
                && a.vehicle.is_none()
                && !a.effects.iter().any(|e| e.id == "minecraft:levitation")
                && (0..horizon_items::equipment::SLOT_NAMES.len()).any(|s| {
                    a.equipment[s].as_ref().is_some_and(|stack| {
                        horizon_client::item_sync::can_glide_using(
                            stack,
                            horizon_items::equipment::SLOT_NAMES[s],
                            items,
                        )
                    })
                });
            if !glides {
                a.fall_flying = false;
            }
        }
        let (world, registry, facts, collision, climbing, movement) = (
            &self.world,
            &self.pack.assets.registry,
            self.res.facts(),
            self.collision,
            world_climbing!(self),
            world_movement!(self),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        // Entity.collide asks for the entities meeting the box stretched
        // by this tick's movement (the fluid push is already in it): the
        // planned delta, fall-flying shaping included, not the velocity
        // travel starts from.
        pass.nearby.clear();
        if let Some(grid) = pass.obstacles.as_mut().filter(|_| travels) {
            let planned = a.planned_move_velocity(world, climbing, medium);
            let area = a.bounds().expand_towards(planned);
            let area = area.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
            grid.near_except(area, Some(a.id), &mut pass.nearby);
        }
        let mut tops: Vec<BlockPos> = Vec::new();
        // Entity.checkFallDamage: a stand not yet in water looks again after its move
        // (`updateInWaterStateAndDoWaterCurrentPushing`, water alone), so the move that
        // takes it into water resets its fall and adds that water's current, as a mob's.
        let fluids = &self.res.motion().fluids;
        let mut entered = false;
        let mut look = |a: &mut horizon_client::entities::ArmorStand| {
            if !in_water && horizon_client::entity_rules::EntityRules::is_pushed_by_fluid(a) {
                let water = horizon_client::entities::update_entity_water(
                    a.bounds(),
                    a.position,
                    a.fluid_eye_y(),
                    &mut a.velocity,
                    world,
                    fluids,
                    &self.loop_context,
                );
                entered = water > 0.0;
            }
        };
        if let Some(step) = a.tick_move_looking(
            &mut scene,
            facts,
            Some(movement),
            climbing,
            medium,
            Some(self.border.geometry()),
            &pass.nearby,
            &self.loop_context,
            &mut look,
        ) {
            // LivingEntity.aiStep: `travel` first, then the blocks' push.
            a.tick_settle(medium, step);
            a.slime_step_on(world, facts, movement);
            a.push_by_bubble_column_over(world, registry, facts, collision, |pos| tops.push(pos));
        }
        let section_step = (a.id, a.previous, a.position);
        loud |= !tops.is_empty();
        for pos in tops {
            self.bubble_column_particles(pos);
        }
        let in_water = in_water || entered;
        // Entity.applyEffectsFromBlocks (26.4): the blocks the stand is inside
        // run first -- a honey slide, cobweb or powder snow each forget the
        // fall so far -- and only then does updateFallDistanceAndCheckFallDamage
        // add this tick's summed movement (un-narrowed) to the fall distance.
        self.armor_stands[i].apply_honey_slide(&self.world, self.res.facts());
        self.armor_stands[i].stick_in_blocks(&self.world, self.res.facts());
        let a = &mut self.armor_stands[i];
        // `LivingEntity.rideTick` forgets the fall after the tick.
        if in_water || riding {
            a.enchantment_fall_distance = 0.0;
        } else {
            a.enchantment_fall_distance += (a.previous.y - a.position.y).max(0.0);
        }
        let landed = a.on_ground && a.enchantment_fall_distance > 0.0;
        if a.on_ground {
            a.enchantment_fall_distance = 0.0;
        }
        // LivingEntity.checkFallDamage: onChangedBlock before the block's fallOn.
        loud |= landed;
        if landed {
            self.armor_stand_location_effects(i, true);
        }
        self.armor_stand_turtle_eggs(i, landed)?;
        if landed {
            let stand = &self.armor_stands[i];
            let (position, bounds) = (stand.position, stand.bounds());
            self.post_landing_event(position, Some(self.landing_pos(position, bounds)), true);
        }
        let a = &self.armor_stands[i];
        if !a.marker && !a.no_gravity {
            // `Entity.getKnownMovement`: the move this tick made. The
            // stand's velocity is zeroed by the stuck move powder snow
            // sets, so it would gate the snowflake away while the stand
            // still travels sideways.
            let known = a.position.subtract(a.previous);
            self.entity_powder_snow_particles(a.previous, a.position, a.bounds(), known, true);
        }
        // LivingEntity.aiStep calls pushEntities after travel. The stand's
        // own doPush is empty; only this shove runs.
        self.push_rideable_minecarts(i);
        let id = self.armor_stands[i].id;
        let saved = ["minecraft:on_fire", "minecraft:in_fire"]
            .map(|damage| self.saved_refuses_damage(id, damage, false));
        let tags = world_items!(self);
        let registry = &self.pack.assets.registry;
        let block_registries = &self.pack.block_registries;
        let hooks = &self.damage_hooks;
        if let Some(damage_type) = self.armor_stands[i].environment_tick_with_hook(
            &mut self.world,
            self.res.facts(),
            registry,
            |world, damage| {
                let vanilla = if damage == "minecraft:on_fire" {
                    saved[0]
                } else {
                    saved[1]
                };
                let source = horizon_client::health::HurtSource {
                    damage_type: damage,
                    causing: 0,
                    direct: 0,
                    position: None,
                };
                horizon_client::health::DamageLevel::of(
                    world,
                    registry,
                    Some(tags),
                    Some(block_registries),
                    hooks,
                )
                .invulnerability_check(
                    horizon_client::health::Hurting::ArmorStand(id as i32, source),
                    vanilla,
                )
            },
        ) {
            pass.dead.push((id, damage_type));
        }
        // Thawing and powder snow act on the stand whatever its key: a stand they touched
        // is not at rest.
        loud |= self.armor_stand_powder_snow_tick(i, freezing_tick);
        // `LivingEntity.tick`, after `aiStep`: the glide count follows the flag.
        {
            let a = &mut self.armor_stands[i];
            a.fall_fly_ticks = if a.fall_flying {
                a.fall_fly_ticks + 1
            } else {
                0
            };
        }
        // This tick started from `rest_key` and, loud or not, may have left the stand at the
        // same key: then every phase above is a fixed point there.
        let after = if !freezing_effect && !loud && pass.dead.len() == dead_before {
            let free = pass.obstacle_free.unwrap_or(false);
            self.stand_rest_key(i, free)
        } else {
            None
        };
        self.armor_stands[i].rest = if rest_key.is_some() && rest_key == after {
            after
        } else {
            None
        };
        if self.armor_stands[i].previous != self.armor_stands[i].position {
            pass.moved.push(self.armor_stands[i].id);
        }
        let (id, from, to) = section_step;
        self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        if pass.dead.len() == dead_before
            && (self.armor_stands.get(i).is_some_and(|a| a.id == id)
                || self.armor_stands.iter().any(|a| a.id == id))
        {
            self.native_tick_post_one(round, id, "minecraft:armor_stand");
            // The Post hook had `&mut self` and may have added or moved an
            // obstacle: the next stand must not reuse the stale grid.
            if round.listening() {
                pass.obstacles = None;
                pass.obstacle_free = None;
            }
        }
        Ok(())
    }
    /// A lid's `Entity.move` for armor stand `i`, one with physics (vanilla's
    /// `!noPhysics`: not a marker, not `NoGravity`), from the game's one lid
    /// push: the stand's own `shove` by `delta`. Against a shulker the stand
    /// ticks in join order (`late_armor_stand_joins` in `tick_world`): one an
    /// earlier shulker can reach has not travelled yet when the push lands,
    /// and one joined before its shulker (or out of its reach) has, as
    /// vanilla's `Entity.move` runs either way. A shulker box's lid moves it
    /// after every entity's tick.
    /// `grid` holds the stands' obstacles, built once per lid at its first stand.
    pub(super) fn lid_shoves_armor_stand(
        &mut self,
        i: usize,
        shulker: Option<u32>,
        delta: Vec3,
        grid: &mut Option<horizon_client::entities::ObstacleGrid>,
    ) {
        let grid = grid.get_or_insert_with(|| self.stand_entity_collisions());
        let mut nearby = Vec::new();
        let a = &mut self.armor_stands[i];
        // Entity.collide: the entities meeting the box stretched by the push.
        let reach = a.bounds().expand_towards(delta);
        let reach = reach.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        grid.near_except(reach, Some(a.id), &mut nearby);
        let scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        a.shove(
            scene,
            delta,
            Some(self.border.geometry()),
            &nearby,
            if shulker.is_some() {
                horizon_world::entity_move::MoverType::Shulker
            } else {
                horizon_world::entity_move::MoverType::ShulkerBox
            },
            &self.loop_context,
        );
    }
    /// `Ravager.roar` with `mob_griefing` on: every armor stand in `area` (the
    /// ravager's box grown by 4) takes `strongKnockback` from the ravager at
    /// `from`. Its `mobAttack` leaves the stand whole (`ArmorStand.hurtServer`:
    /// not a damage type that breaks one).
    pub(super) fn roar_pushes_armor_stands(&mut self, area: Aabb, from: [f64; 3]) {
        for a in self.armor_stands.iter_mut() {
            let (width, height) = stand_box(a);
            let half = f64::from(width) / 2.0;
            let p = a.position;
            let bounds = Aabb::new(
                Vec3::new(p.x - half, p.y, p.z - half),
                Vec3::new(p.x + half, p.y + f64::from(height), p.z + half),
            );
            if a.health <= 0.0 || !bounds.intersects(area) {
                continue;
            }
            let (xd, zd) = (p.x - from[0], p.z - from[2]);
            let dd = (xd * xd + zd * zd).max(0.001);
            // Entity.push.
            a.velocity = a
                .velocity
                .add_vector(Vec3::new(xd / dd * 4.0, 0.2, zd / dd * 4.0));
        }
    }
    pub(in crate::game) fn stand_can_freeze(&self, a: &ArmorStand) -> bool {
        // LivingEntity.canFreeze checks both the type's current data pack
        // tags and freeze-immune wearables in any armor slot, including body.
        let immune = self
            .res
            .items()
            .item_tags
            .get("minecraft:freeze_immune_wearables");
        a.fire_ticks <= 0
            && !self.entity_type_is("minecraft:immune_to_freezing", "minecraft:armor_stand")
            && ![
                horizon_items::equipment::HEAD,
                horizon_items::equipment::CHEST,
                horizon_items::equipment::LEGS,
                horizon_items::equipment::FEET,
                horizon_items::equipment::BODY,
            ]
            .into_iter()
            .filter_map(|slot| a.equipment.get(slot))
            .any(|stack| immune.is_some_and(|tag| tag.contains(&*stack.item)))
    }

    /// Powder snow's `PowderSnowBlock.entityInside` for armor stand `i`, then
    /// `LivingEntity.aiStep`'s freezing step. Both run after the stand's
    /// `baseTick` fire and its block ignition (`environment_tick`), as
    /// `applyEffectsFromBlocks` applies FREEZE, the IGNITEs, then EXTINGUISH:
    /// - every snow block the moving box meets counts: the feet check
    ///   (`getInBlockState`) gates only the slowdown and the snowflakes (a
    ///   stand reaching into snow with its head freezes and is put out,
    ///   measured against the server);
    /// - a burning stand melts that snow (`runBefore(EXTINGUISH)`:
    ///   `destroyBlock` under `mobGriefing`, a stand being no player) or takes
    ///   a level out of a cauldron, and EXTINGUISH's `clearFire` puts it out;
    /// - FREEZE adds a tick (up to `getTicksRequiredToFreeze`) while the stand
    ///   can freeze; Freezing also holds off thawing by two. A fire block (`CLEAR_FREEZE`)
    ///   or lava (`igniteForTicks`) clears the freeze first, so it ends at 0.
    ///
    /// A marker or `NoGravity` stand has `noPhysics`, so no block reaches it
    /// (`Entity.isAffectedByBlocks`), but it still thaws. A stand's
    /// `TicksFrozen` is its loaded tag's, as its `Air` is. Freeze damage needs
    /// nothing here: `ArmorStand.hurtServer` ignores it. True when the stand was in snow or
    /// frozen, a tick that is not a fixed point (see `stand_rest_key`).
    fn armor_stand_powder_snow_tick(&mut self, i: usize, freezing_tick: bool) -> bool {
        let facts = self.res.facts();
        let a = &self.armor_stands[i];
        let snow = if Entity::no_physics(a, a.no_physics) {
            Vec::new()
        } else {
            horizon_client::powder_snow::contacts(a.previous, a.position, a.bounds(), false, |p| {
                &*facts.get(self.world.block(p.x, p.y, p.z)).name == "minecraft:powder_snow"
            })
        };
        let put_out_by = if a.fire_ticks > 0 && !Entity::no_physics(a, a.no_physics) {
            let registry = &self.pack.assets.registry;
            let fall = a.enchantment_fall_distance;
            horizon_client::block_contact::put_out_by(
                a.previous,
                a.position,
                a.bounds(),
                fall,
                |p| registry.state(self.world.block(p.x, p.y, p.z)),
            )
        } else {
            Vec::new()
        };
        if !put_out_by.is_empty() {
            let at = [a.position.x, a.position.y, a.position.z];
            self.armor_stands[i].fire_ticks = 0;
            for pos in put_out_by {
                self.put_out_by_block(pos);
            }
            self.extinguish_sound(at);
        }
        let a = &self.armor_stands[i];
        let id = a.id;
        let saved_frozen = self
            .persist
            .raw
            .get(&id)
            .map_or(0, crate::game::boats::saved_ticks_frozen);
        let frozen = if freezing_tick {
            saved_frozen
                .wrapping_add(1)
                .min(horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE)
        } else {
            saved_frozen
        };
        let in_snow = !snow.is_empty();
        if !in_snow && frozen == 0 && !freezing_tick {
            return false;
        }
        let cleared = a.freeze_cleared_by_blocks(&self.world, self.res.facts());
        let can_freeze = self.stand_can_freeze(a);
        // Java's int arithmetic wraps at the ends.
        let next = if cleared {
            0
        } else if in_snow && can_freeze {
            frozen
                .wrapping_add(1)
                .min(horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE)
        } else if can_freeze && a.has_effect("minecraft:freezing") {
            frozen
        } else {
            frozen.wrapping_sub(2).max(0)
        };
        if next == saved_frozen {
            return false;
        }
        let horizon_core::nbt::Tag::Compound(map) = self
            .persist
            .raw
            .entry(id)
            .or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()))
        else {
            return true;
        };
        crate::game::boats::put_ticks_frozen(map, next);
        true
    }
    /// `ArmorStand.pushEntities`: a plain minecart (`RIDABLE_MINECARTS`,
    /// `AbstractMinecart.isRideable`) whose box meets the stand's is shoved
    /// when `distanceToSqr` is at most 0.2. `AbstractMinecart.push` of a
    /// non-cart adds the push to the cart and a quarter of it to the stand
    /// (`Entity.push(double)` does not consult `isPushable`). A stand with no
    /// physics (`Marker` or `NoGravity`, `ArmorStand.hasPhysics` / `noPhysics`)
    /// or one riding that cart does not shove it.
    fn push_rideable_minecarts(&mut self, i: usize) {
        let stand = &self.armor_stands[i];
        if stand.marker || stand.no_gravity {
            return;
        }
        let stand_pos = stand.position;
        let stand_box = stand.bounds();
        let vehicle = stand.vehicle;
        let mut applied = Vec::new();
        for (j, cart, cart_box) in self.carts_meeting(stand_box) {
            let Some(shove) = armor_stand_cart_shove(
                stand_pos,
                stand_box,
                cart.position,
                cart_box,
                cart.kind,
                vehicle == Some(cart.id),
            ) else {
                continue;
            };
            applied.push((j, shove));
        }
        let mut stand_x = 0.0;
        let mut stand_z = 0.0;
        for (j, shove) in applied {
            self.carts.update(j, |cart| {
                cart.velocity.x += shove.cart_x;
                cart.velocity.z += shove.cart_z;
            });
            stand_x += shove.stand_x;
            stand_z += shove.stand_z;
        }
        if stand_x != 0.0 || stand_z != 0.0 {
            let stand = &mut self.armor_stands[i];
            stand.velocity.x += stand_x;
            stand.velocity.z += stand_z;
        }
    }
    /// An armor stand is a `LivingEntity`, so the egg under it
    /// (`getOnPosLegacy`) cracks like under a mob: `TurtleEggBlock.fallOn` one
    /// landing in 3 (`Entity.move`'s `checkFallDamage`), then `stepOn` one tick
    /// in 100 while it is on the ground (`LivingEntity.aiStep`'s
    /// `applyEffectsFromBlocks`, after `travel`, so a marker that has landed
    /// still steps). `canDestroyEgg` wants mob griefing before the level's roll.
    fn armor_stand_turtle_eggs(&mut self, i: usize, landed: bool) -> Result<()> {
        let stand = &self.armor_stands[i];
        if !stand.on_ground || self.remote.is_some() || self.options.execution_role.is_client() {
            return Ok(());
        }
        let p = stand.on_pos_legacy(|p| {
            let name = &self.res.facts().get(self.world.block(p.x, p.y, p.z)).name;
            let tags = &self.res.items().block_tags;
            [
                "minecraft:fences",
                "minecraft:walls",
                "minecraft:fence_gates",
            ]
            .iter()
            .any(|t| tags.get(*t).is_some_and(|s| s.contains(&**name)))
        });
        // `BrittleIceBlock.stepOn`: an armor stand is a living entity.
        let brittle = self
            .pack
            .assets
            .registry
            .state(self.world.block(p.x, p.y, p.z))
            .is_some_and(|s| s.name == "minecraft:brittle_ice");
        if brittle
            && !self
                .res
                .items()
                .entity_type_tags
                .get("minecraft:does_not_break_brittle_ice")
                .is_some_and(|kinds| kinds.contains("minecraft:armor_stand"))
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
        {
            self.brittle_ice_step(p)?;
        }
        for chance in [landed.then_some(3), Some(100)].into_iter().flatten() {
            let egg = self
                .pack
                .assets
                .registry
                .state(self.world.block(p.x, p.y, p.z))
                .is_some_and(|s| s.name == "minecraft:turtle_egg");
            if egg
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
                && self.world.random.next_int_bound(chance).unwrap_or(1) == 0
            {
                self.crack_turtle_egg([p.x, p.y, p.z])?;
            }
        }
        Ok(())
    }
    /// `ArmorStand.brokenByAnything` rolls the stand's entity loot table before
    /// the equipment. The resulting list crosses the existing living-drops hook;
    /// the stand item and equipment pop outside it, as in vanilla.
    fn armor_stand_death_drops(&mut self, stand: &ArmorStand, damage_type: &str, causing: u32) {
        let source = (!mod_api::__private::mods().is_empty())
            .then(|| super::creatures::death_hurt_source(damage_type, causing));
        let dying = super::creatures::DyingDrops {
            entity: stand.id,
            kind: "minecraft:armor_stand",
            player: None,
            source,
            recently_hit: false,
            mint: None,
        };
        let (dying, stacks) = armor_stand_dying_drops(
            stand,
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS),
            dying,
            |table| {
                let Some(loot) = horizon_client::structure_blocks::loot_data(
                    &self.options.resources,
                    &self.pack_files(),
                    self.res.item_defaults(),
                ) else {
                    return Vec::new();
                };
                if !loot.has_table(table) {
                    return Vec::new();
                }
                let params = horizon_world::loot::EntityLootParams {
                    this: horizon_world::loot::LootEntity {
                        on_fire: stand.fire_ticks > 0,
                        baby: false,
                        position: Some([stand.position.x, stand.position.y, stand.position.z]),
                        custom_name: stand
                            .custom_name
                            .as_ref()
                            .map(|n| horizon_client::scoreboard::component_tag(&n.component())),
                        custom_data: self.custom_data_of(super::commands::Target::Stand(stand.id)),
                        ..horizon_world::loot::LootEntity::new("minecraft:armor_stand")
                    },
                    origin: Some([stand.position.x, stand.position.y, stand.position.z]),
                    ..Default::default()
                };
                match loot.random_sequence(table) {
                    Some(sequence) => loot.roll_entity(
                        table,
                        self.rand_sequences.get(sequence, self.level.seed),
                        &params,
                    ),
                    None => loot.roll_entity(table, &mut self.world.random, &params),
                }
            },
        );
        self.drop_death_items(
            &dying,
            stacks
                .into_iter()
                .map(|(stack, at)| (stack, at, 0))
                .collect(),
            |_, _| None,
        );
    }
    /// `entity_damaged_detail` for a stand `id` hit by `damage_type` from `causing`.
    pub(in crate::game) fn stand_damaged(&mut self, id: u32, damage_type: &str, causing: u32) {
        self.native_entity_damaged_detail(mod_api::__private::EntityDamagedDetailCall {
            entity: id,
            kind: "minecraft:armor_stand",
            damage_type,
            causing,
        });
    }
    /// `ArmorStand.brokenByAnything`, then `kill`, as burning out or a blast
    /// breaks a stand: its equipment pops above its block, the stand item does
    /// not drop.
    pub(super) fn break_armor_stand_by_anything(
        &mut self,
        i: usize,
        damage_type: &str,
        causing: u32,
    ) {
        let id = self.armor_stands[i].id;
        self.stand_damaged(id, damage_type, causing);
        // A damage listener may have removed this or another stand: find it again.
        let Some(i) = self.armor_stands.iter().position(|a| a.id == id) else {
            return;
        };
        let a = self.armor_stands.remove(i);
        let at = [a.position.x, a.position.y, a.position.z];
        // `brokenByAnything` plays the break sound before its drops, as the
        // player-break path above does.
        self.audio
            .play("minecraft:entity.armor_stand.break", Some(at), 1.0, 1.0);
        self.armor_stand_death_drops(&a, damage_type, causing);
        let source = self
            .level_entity(causing as i32)
            .or(Some(super::commands::Target::Stand(a.id)));
        let (pos, drops) = broken_armor_stand_equipment(a, &world_stations!(self).enchantments);
        for stack in drops {
            self.pop_resource(pos, stack);
        }
        self.entity_killed_event_by(at, source);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
    }
    /// `ArmorStand.hurtServer` for a command's damage of `damage_type` from the
    /// causing entity `causing`, up to its sources that act and still return
    /// false: a blast breaks the stand (`brokenByAnything`, `kill`), fire that
    /// ignites stands lights it (or burns a burning one 0.15), and burning
    /// takes 4 health, all returning false. A source in
    /// `#can_break_armor_stand` or `#always_kills_armor_stands` hurts the
    /// stand as a player's hit does and returns true; every other source is
    /// refused (false), as `/damage` fails for it in vanilla.
    pub(super) fn command_damage_stand(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<super::commands::Target>,
    ) -> bool {
        use super::commands::Target;
        let Some(i) = self.armor_stands.iter().position(|a| a.id == id) else {
            return false;
        };
        let registry = &self.health_resources.damage;
        let Some(kind) = registry.id(damage_type) else {
            return false;
        };
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
        {
            return false;
        }
        if registry.in_tag(kind, "minecraft:bypasses_invulnerability") {
            self.kill_target(Target::Stand(id));
            return false;
        }
        // Entity.isInvulnerableToBase: the flag, unless a creative player hits.
        let creative = match causing {
            Some(Target::Player) => self.creative,
            Some(Target::Guest(conn)) => self.command_guest(conn).is_some_and(|g| g.creative()),
            _ => false,
        };
        let invulnerable = self
            .persist
            .raw
            .get(&id)
            .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Invulnerable"));
        // Entity.isInvulnerableToBase: the flag, then EnchantmentHelper.isImmuneToDamage.
        let a = &self.armor_stands[i];
        if (invulnerable && !creative)
            || a.invisible
            || a.marker
            || self.stand_immune_to_damage(i, damage_type, causing)
        {
            return false;
        }
        // ArmorStand.hurtServer attributes its game events to the source
        // entity: the player, a LAN guest or the mob.
        let by = match causing {
            Some(Target::Player | Target::Guest(_) | Target::Mob(_)) => causing,
            _ => None,
        };
        let registry = &self.health_resources.damage;
        let tagged = |tag: &str| registry.in_tag(kind, tag);
        let (explosion, ignites, burns) = (
            tagged("minecraft:is_explosion"),
            tagged("minecraft:ignites_armor_stands"),
            tagged("minecraft:burns_armor_stands"),
        );
        let causing_id = causing
            .and_then(|target| self.network_entity_id(target))
            .unwrap_or(0) as u32;
        let (breaks, always_kills) = (
            tagged("minecraft:can_break_armor_stand"),
            tagged("minecraft:always_kills_armor_stands"),
        );
        if explosion {
            self.break_armor_stand_by_anything(i, damage_type, causing_id);
            return false;
        }
        if ignites {
            if self.armor_stands[i].fire_ticks > 0 {
                self.cause_stand_damage(i, 0.15, damage_type, causing_id);
            } else {
                // igniteForSeconds(5.0f): at least 100 ticks, and
                // Entity.igniteForTicks calls clearFreeze.
                let a = &mut self.armor_stands[i];
                a.fire_ticks = a.fire_ticks.max(100);
                if let Some(horizon_core::nbt::Tag::Compound(map)) = self.persist.raw.get_mut(&id) {
                    map.remove(&"TicksFrozen".into());
                }
            }
            return false;
        }
        if burns && self.armor_stands[i].health > 0.5 {
            self.cause_stand_damage(i, 4.0, damage_type, causing_id);
            return false;
        }
        if !breaks && !always_kills {
            return false;
        }
        // A causing player who may not build (adventure, spectator) cannot.
        let may_build = match causing {
            Some(Target::Player) => self.may_build(),
            Some(Target::Guest(conn)) => self
                .command_guest(conn)
                .is_none_or(|g| g.abilities.may_build),
            _ => true,
        };
        if !may_build {
            return false;
        }
        self.break_armor_stand_by_hit(i, creative, always_kills, by)
    }
    /// `MobEffectInstance.tickServer` for a stand's content-mod effects, as
    /// `ai::tick_effects` asks `ModEffectTicks` for a mob's: shouldApply and
    /// apply through the same `mod_effect_tick` the mob path uses, its
    /// heal changes landed on the stand and its hurt changes admitted by
    /// `ArmorStand.hurtServer` (`mod_hurt_stand`), and a refused effect
    /// marked spent so the stand tick drops it before counting down.
    /// `ticks` is (registry index, count, amplifier, effect id) per effect.
    fn tick_stand_mod_effects(
        &mut self,
        stand_id: u32,
        ticks: &[(usize, i32, i32, &'static str)],
        max_health: f32,
    ) {
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return;
        };
        for &(index, count, amplifier, effect_id) in ticks {
            let Some(effect) = mod_api::__private::effect_key_by_index(index) else {
                continue;
            };
            let Some(stand) = self.armor_stands.iter().find(|a| a.id == stand_id) else {
                return;
            };
            // An effect an earlier one in this pass ended (duration 0) is no longer active.
            let active_effects: Vec<mod_api::EffectKey> = stand
                .effects
                .iter()
                .filter(|e| e.duration == -1 || e.duration > 0)
                .filter_map(|e| {
                    e.registry_index
                        .and_then(mod_api::__private::effect_key_by_index)
                        .or_else(|| mod_api::__private::effect_key(e.id))
                })
                .collect();
            let holder = mod_api::LivingRef::new(mod_api::EntityRef::new(epoch, stand_id));
            let (keep, changes) = self.mod_effect_tick(
                effect,
                Some(stand_id as i32),
                count,
                amplifier,
                holder,
                stand.health,
                max_health,
                None,
                &active_effects,
            );
            for change in changes {
                match change {
                    mod_api::EffectTickChange::Heal(amount) => {
                        if let Some(at) = self.armor_stands.iter().position(|a| a.id == stand_id)
                            && self.armor_stands[at].health > 0.0
                        {
                            let a = &mut self.armor_stands[at];
                            a.health = (a.health + amount).clamp(0.0, max_health);
                        }
                    }
                    // Through hurtServer admission, as a mob's hurt is:
                    // a refused source deals nothing (see `mod_hurt_stand`).
                    mod_api::EffectTickChange::Hurt(source, amount) => {
                        self.mod_hurt_stand(stand_id, &source, amount);
                    }
                    _ => {}
                }
            }
            if !keep
                && let Some(at) = self.armor_stands.iter().position(|a| a.id == stand_id)
                && let Some(e) = self.armor_stands[at]
                    .effects
                    .iter_mut()
                    .find(|e| e.id == effect_id)
            {
                e.duration = 0;
            }
        }
    }

    /// A mod effect's Hurt change on a stand, through
    /// `ArmorStand.hurtServer` admission (`command_damage_stand`'s tag
    /// gates, as `/damage` asks it): a refused source — magic, wither, and
    /// every type outside the explosion/ignites/burns/can-break/always-kills
    /// tags — deals nothing; an admitted source acts with hurtServer's own
    /// fixed amounts and break/kill handling (the change's amount unused,
    /// as vanilla's hurtServer ignores it for a stand). An unregistered
    /// damage type hurts nothing, as on the mob path.
    pub(in crate::game) fn mod_hurt_stand(&mut self, stand_id: u32, source: &str, _amount: f32) {
        let _ = self.command_damage_stand(stand_id, source, None);
    }

    /// `LivingEntity.onEffectAdded` / `onEffectUpdated` / `onEffectsRemoved`
    /// for the stand `id`: a mob's effects carry their attribute modifiers
    /// derived (`finalize::effect_modifiers`), but a stand's are permanent
    /// modifiers on its live map (`MobEffect.addAttributeModifier`'s, scaled
    /// by the amplifier plus one), so attribute reads, the attribute sync and
    /// the save's `attributes` list see them while the effect is active and
    /// stop seeing them once it is spent, cleared or replaced at another
    /// amplifier. Only the effect modifiers are reconciled: the transient
    /// modifiers a worn item put on the same attribute stay. The instances
    /// stay made after the last effect modifier goes (vanilla's
    /// `getAttributeInstance` made them), so the save keeps packing their
    /// bases. A mod effect's declared modifier ids are not in the vanilla
    /// table, so what this applied is recorded on the stand
    /// (`effect_modifiers`) and read back here as removal candidates: a
    /// cleared or spent mod effect's modifier leaves with it instead of
    /// leaking into the save. `absorption_grant` is the give path's word
    /// that an absorption effect was just given (its incoming amplifier):
    /// vanilla's `addEffect` calls `onEffectStarted` on every accepted
    /// give — new, replacing, or hidden-weaker alike — topping the amount
    /// up to the incoming grant, clamped to the active maximum; every
    /// other reconcile only clamps, so consumed absorption stays consumed.
    pub(in crate::game) fn sync_stand_effect_modifiers(
        &mut self,
        id: u32,
        absorption_grant: Option<i32>,
    ) {
        const KIND: &str = "minecraft:armor_stand";
        // The effects `effects::effect_modifier` knows a modifier for: their
        // attributes are the ones a spent effect can leave a modifier on.
        const MODIFIER_EFFECTS: [&str; 12] = [
            "speed",
            "slowness",
            "haste",
            "mining_fatigue",
            "strength",
            "weakness",
            "jump_boost",
            "health_boost",
            "absorption",
            "luck",
            "unluck",
            "invisibility",
        ];
        let catalog = self.motion.attributes.clone();
        let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
            return;
        };
        let mut desired: Vec<(&'static str, Modifier)> = Vec::new();
        for e in &a.effects {
            let scale = f64::from(e.amplifier + 1);
            for (attribute, modifier_id, amount, operation) in
                horizon_client::effects::effect_modifiers(e.id)
            {
                let operation = match operation {
                    "add_multiplied_base" => Operation::AddMultipliedBase,
                    "add_multiplied_total" => Operation::AddMultipliedTotal,
                    _ => Operation::AddValue,
                };
                if let Ok(modifier) = Modifier::new(modifier_id, amount * scale, operation) {
                    desired.push((attribute, modifier));
                }
            }
        }
        let mut attributes: Vec<&'static str> =
            desired.iter().map(|(attribute, _)| *attribute).collect();
        // Attributes a recorded (mod) effect modifier sits on: its effect
        // may already be gone, and the attribute still needs reconciling.
        for (attribute, _) in &a.effect_modifiers {
            if !attributes.contains(attribute) {
                attributes.push(attribute);
            }
        }
        for name in MODIFIER_EFFECTS {
            if let Some((attribute, _, _, _)) = horizon_client::effects::effect_modifier(name)
                && !attributes.contains(&attribute)
            {
                attributes.push(attribute);
            }
        }
        let mut health_touched = false;
        let mut absorption_touched = false;
        for attribute in attributes {
            // The modifier ids an effect can hold on this attribute: the
            // vanilla ones from the table, and any a mod effect declares.
            let mut candidate_ids: Vec<String> = MODIFIER_EFFECTS
                .iter()
                .filter_map(|name| horizon_client::effects::effect_modifier(name))
                .filter(|(a, _, _, _)| *a == attribute)
                .map(|(_, modifier_id, _, _)| modifier_id.to_owned())
                .collect();
            let want: Vec<Modifier> = desired
                .iter()
                .filter(|(a, _)| *a == attribute)
                .map(|(_, modifier)| modifier.clone())
                .collect();
            for modifier in &want {
                if !candidate_ids.iter().any(|c| c == modifier.id()) {
                    candidate_ids.push(modifier.id().to_owned());
                }
            }
            // What an earlier reconcile applied for a mod effect whose
            // declaration no table here names: recorded when applied, so
            // its removal candidates survive the effect itself.
            for (recorded_attribute, recorded_id) in &a.effect_modifiers {
                if *recorded_attribute == attribute
                    && !candidate_ids.iter().any(|c| c == recorded_id)
                {
                    candidate_ids.push(recorded_id.clone());
                }
            }
            // An attribute no active effect touches and no instance holds
            // yet is skipped without a read: reading it would make the
            // instance (`getAttributeInstance` does, a cached read does
            // not), and the save would pack an entry vanilla never made.
            if want.is_empty()
                && !a.live.unbuilt_names(attribute)
                && !a.live.built().is_some_and(|map| {
                    map.key(attribute)
                        .is_some_and(|key| map.lookup(Some(&key)).is_some())
                })
            {
                continue;
            }
            // None: the type has no such attribute (`getAttributeInstance`
            // is null), so vanilla adds no modifier there.
            let Some(current) = a.live.modifiers(&catalog, KIND, attribute, Vec::new) else {
                continue;
            };
            let held: Vec<&Modifier> = current
                .iter()
                .filter(|m| candidate_ids.iter().any(|c| c == m.id()))
                .collect();
            let same = held.len() == want.len()
                && want.iter().all(|w| {
                    held.iter().any(|h| {
                        h.id() == w.id()
                            && h.amount() == w.amount()
                            && h.operation() == w.operation()
                    })
                });
            // Any effect-owned modifier removed or changed on these attributes (a mod effect's
            // included) moves the maximum the amount is clamped to.
            if attribute == "minecraft:max_health"
                && (held
                    .iter()
                    .any(|m| m.id() == "minecraft:effect.health_boost")
                    || !want.is_empty()
                    || !same)
            {
                health_touched = true;
            }
            if attribute == "minecraft:max_absorption"
                && (held.iter().any(|m| m.id() == "minecraft:effect.absorption")
                    || !want.is_empty()
                    || !same)
            {
                absorption_touched = true;
            }
            if same {
                continue;
            }
            let edits = want.clone();
            let removals: Vec<String> = candidate_ids
                .iter()
                .filter(|cid| !edits.iter().any(|m| m.id() == cid.as_str()))
                .cloned()
                .collect();
            a.live.edit(
                &catalog,
                KIND,
                attribute,
                true,
                Vec::new,
                |instance, observer| {
                    for modifier in &edits {
                        instance.add_or_replace_permanent(modifier.clone(), observer)?;
                    }
                    for modifier_id in &removals {
                        instance.remove(modifier_id, observer)?;
                    }
                    Ok(())
                },
            );
            if attribute == "minecraft:movement_speed" {
                a.speed_instance = true;
            }
        }
        // Record what the active effects hold now, for the next reconcile's
        // removal candidates (a mod effect's own ids included).
        a.effect_modifiers = desired
            .iter()
            .map(|(attribute, modifier)| (*attribute, modifier.id().to_owned()))
            .collect();
        // `LivingEntity.onAttributeUpdated(MAX_HEALTH)` after a Health Boost
        // change: a lowered maximum lowers the health (nothing is healed).
        if health_touched
            && let Some(max) = a.live.read(
                &catalog,
                KIND,
                "minecraft:max_health",
                horizon_world::attribute_map::ValueKind::Computed,
                Vec::new,
            )
        {
            let max = max as f32;
            if a.health > max {
                a.health = max;
            }
        }
        // The absorption amount: only a just-(re)added Absorption effect
        // tops it up (`AbsorptionMobEffect.onEffectStarted`, reached from
        // the give path); every other reconcile — ticks, clears, a hidden
        // promotion — only clamps it to the remaining maximum
        // (`onAttributeUpdated`), so consumed absorption stays consumed
        // until the effect itself drops at zero in the tick.
        if absorption_touched {
            let max_absorption = a
                .live
                .read(
                    &catalog,
                    KIND,
                    "minecraft:max_absorption",
                    horizon_world::attribute_map::ValueKind::Computed,
                    Vec::new,
                )
                .map(|v| v as f32)
                .unwrap_or(0.0)
                .max(0.0);
            if let Some(grant_amplifier) = absorption_grant
                && a.effects.iter().any(|e| e.id == "minecraft:absorption")
            {
                let grant = 4.0 * (grant_amplifier + 1) as f32;
                a.absorption_amount = a.absorption_amount.max(grant).clamp(0.0, max_absorption);
            } else {
                a.absorption_amount = a.absorption_amount.clamp(0.0, max_absorption);
            }
        }
    }

    /// `EnchantmentHelper.isImmuneToDamage` for the stand at `i`: whether an
    /// enchantment on an active equipment slot has a `minecraft:damage_immunity`
    /// effect whose requirements hold for `damage_type` and `causing`.
    fn stand_immune_to_damage(
        &mut self,
        i: usize,
        damage_type: &str,
        causing: Option<super::commands::Target>,
    ) -> bool {
        use super::commands::Target;
        let mut checks = Vec::new();
        let equipment = &self.armor_stands[i].equipment;
        for (stack, slot) in equipment.iter().zip(ArmorStand::SLOTS) {
            let Some(stack) = stack else { continue };
            let armor = matches!(slot, "head" | "chest" | "legs" | "feet");
            let hand = matches!(slot, "mainhand" | "offhand");
            for (id, level) in stack.enchantments() {
                let Some(def) = self.res.stations().enchantments.get(id) else {
                    continue;
                };
                if !def.slots.iter().any(|s| {
                    s == slot || s == "any" || (s == "armor" && armor) || (s == "hand" && hand)
                }) {
                    continue;
                }
                let immunity = &def.effects["minecraft:damage_immunity"];
                for entry in immunity.as_array().into_iter().flatten() {
                    checks.push((entry.get("requirements").cloned(), *level));
                }
            }
        }
        if checks.is_empty() {
            return false;
        }
        let attacker = match causing {
            Some(Target::Player | Target::Guest(_)) => Some("minecraft:player".to_owned()),
            Some(Target::Mob(m_id)) => self
                .mobs
                .iter()
                .find(|m| m.id == m_id)
                .map(|m| m.kind.id.clone()),
            Some(Target::Stand(_)) => Some("minecraft:armor_stand".to_owned()),
            _ => None,
        };
        let canonical = if damage_type.contains(':') {
            damage_type.to_owned()
        } else {
            format!("minecraft:{damage_type}")
        };
        let ctx = horizon_client::enchant::EffectContext {
            items: Some(self.res.items()),
            damage_type: Some(&canonical),
            is_direct: attacker.is_some(),
            this: Some("minecraft:armor_stand"),
            attacker: attacker.as_deref(),
            direct_attacker: attacker.as_deref(),
            // `Enchantment.damageContext`: ORIGIN is the stand's position.
            origin: Some([
                self.armor_stands[i].position.x,
                self.armor_stands[i].position.y,
                self.armor_stands[i].position.z,
            ]),
            ..Default::default()
        };
        let ench = &self.res.stations().enchantments;
        let rng = &mut self.world.random;
        for (req, level) in checks {
            if req.is_none_or(|r| ench.condition(&r, level, &ctx, rng)) {
                return true;
            }
        }
        false
    }
    /// `ArmorStand.causeDamage`: the health less `amount`, broken by anything
    /// at 0.5 or less.
    fn cause_stand_damage(&mut self, i: usize, amount: f32, damage_type: &str, causing: u32) {
        let health = self.armor_stands[i].health - amount;
        if health <= 0.5 {
            self.break_armor_stand_by_anything(i, damage_type, causing);
        } else {
            let at = self.armor_stands[i].position;
            self.armor_stands[i].health = health;
            self.stand_game_event(
                "minecraft:entity_damage",
                [at.x, at.y, at.z],
                self.level_entity(causing as i32),
            );
        }
    }
    /// ArmorStandRenderer: the stand with its default pose, then armor layers.
    pub(super) fn armor_stand_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&ArmorStand, &mut Vec<Vertex>) + '_ {
        // The stands' models posed on the GPU path (`mobs::skin`), when it runs this frame.
        let skinning = self.skinning();
        let epoch = skinning.then(|| self.stand_epoch());
        let hooks = self.stand_hooks();
        move |a, out| {
            if self.hides_as_camera(a.id) {
                return;
            }
            // ArmorStand.shouldRenderAtSqrDistance: 256 times the box's mean
            // edge (4 for a marker's empty box), whatever the entity distance.
            // LivingEntityRenderer grows the culling box by 0.5 for a dragon head.
            let (width, height) = a.box_size();
            let (width, height) = (f64::from(width), f64::from(height));
            let edge = (width + height + width) / 3.0 * 4.0;
            // 26.3 compares the size with RenderSystem.DEFAULT_DEPTH_CLEAR_VALUE,
            // which is 0.0 (reverse Z; the bytecode is `dconst_0`): an empty
            // marker box falls back to 4, so a visible marker stand draws.
            // Holograms stay hidden through the invisible flag instead.
            let range = if edge == 0.0 { 4.0 } else { edge } * 64.0;
            let dragon = a.equipment[5]
                .as_ref()
                .is_some_and(|i| &*i.item == "minecraft:dragon_head");
            let Some(sight) = self.standing_entity_sight(
                camera,
                super::entity_culling::at(a.previous),
                super::entity_culling::at(a.position),
                alpha,
                width,
                height,
                range,
                if dragon { 0.5 } else { 0.0 },
            ) else {
                return;
            };
            // Asked before the cull: a mod may light a stand that terrain hides. None for a
            // stand only the ray scene reaches, which has no outline on screen.
            let outline = self.stand_outline(a.id).filter(|_| sight.camera);
            let culling = self.sighted_decision(sight, || {
                if outline.is_some() {
                    super::entity_culling::EntityCullDecision::Bypass
                } else {
                    self.entity_cull_decision(a, alpha)
                }
            });
            if culling.hides_entity() {
                return;
            }
            let entity_start = out.len();
            self.mark_motion(entity_start, Self::MOTION_OBJECT | u64::from(a.id));
            // EntityRenderer: drawn between last tick's position and this one's.
            let at = a.render_position(alpha);
            let p = super::entity_culling::at(at) - camera;
            // setupRotations: 180 - body yaw, plus the wobble for 5 ticks after a hit.
            let wiggle = (self.world.game_time - a.last_hit) as f32 + alpha as f32;
            let wobble = if wiggle < 5.0 {
                (wiggle / 1.5 * std::f32::consts::PI).sin() * 3.0
            } else {
                0.0
            };
            // LivingEntityRenderer.submit scales by `state.scale` before setupRotations.
            // `setupRotations` without the position: what kept draws are posed under.
            let local = glam::Mat4::from_scale(glam::Vec3::splat(a.scale))
                * glam::Mat4::from_rotation_y(
                    (180.0 - a.render_yaw(alpha as f32) + wobble).to_radians(),
                )
                * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
            // `EntityRenderer.getPackedLightCoords`: the block
            // `ArmorStand.getLightProbePosition` gives - the brightest cell of a
            // marker's own box, else the stand's eye - at 15 block light while
            // it burns.
            let probe = a.light_probe(alpha, |x, y, z| self.world.light(x, y, z));
            let light = self.world.light(probe[0], probe[1], probe[2]);
            let packed = a.render_light(light);
            let at = p.as_vec3();
            // Simplify Decorations Past: past it the hands are empty.
            let far = self.distant_entities.borrow_mut().is_far(
                a.id,
                p.length_squared(),
                self.settings.horizon.simple_distant_decorations,
            );
            let frame = super::native_stand_draw::StandFrame {
                partial: alpha as f32,
                camera,
                light: packed,
                model: glam::Mat4::from_translation(at) * local,
            };
            let hidden = self.mod_stand_pre(&hooks, a, frame, out);
            let drawn = hidden.is_some();
            let _appearance = drawn
                .then(|| self.mod_stand_appearance(a, alpha as f32))
                .flatten();
            // A name no part of the model has refuses the model, as a mob's does.
            let hidden = hidden
                .as_ref()
                .filter(|hidden| hidden.is_empty() || self.stand_has_parts(a, hidden));
            // Where the body model starts and ends, among the vertices and the posed jobs.
            let body_start = out.len();
            let mut body_end = (body_start, 0);
            let skinned = if let Some(hidden) = hidden
                && let Some(epoch) = &epoch
            {
                let mut models = self.skin_models.borrow_mut();
                let mut frame = self.skin_frame.borrow_mut();
                let mark = frame.mark();
                let mut skin = horizon_client::mobs::skin::Skin::new(&mut models, &mut frame)
                    .with_bounds(self.needs_skinned_bounds());
                body_end = self.kept_armor_stand(
                    a,
                    (at, local),
                    packed,
                    far,
                    hidden,
                    epoch,
                    &mut skin,
                    out,
                );
                Some((mark, skin.bounds))
            } else {
                if let Some(hidden) = hidden {
                    body_end =
                        self.armor_stand_vertices(a, frame.model, packed, far, hidden, None, out);
                }
                None
            };
            if drawn {
                let parts = hooks
                    .reads_parts()
                    .then(|| self.stand_posed_parts(a, hidden))
                    .flatten();
                self.mod_stand_post(&hooks, a, parts, frame, out);
            }
            if let Some(rgb) = outline {
                let drawn = StandOutline {
                    entity_start,
                    body_start,
                    body_end,
                    first_job: skinned.map(|((first, _, _), _)| first),
                };
                self.mark_stand_outline(a, rgb, drawn, out);
                // LivingEntityRenderer.getRenderType: an invisible glowing body still draws
                // its outline, never its picture.
                if a.invisible
                    && !a.marker
                    && let Some(hidden) = hidden
                {
                    let mut silhouette = Vec::new();
                    self.armor_stand_silhouette(a, frame.model, packed, hidden, &mut silhouette);
                    self.mark_outline(&silhouette, rgb);
                }
            }
            if culling.rays_only() {
                self.ray_only(out, entity_start);
            } else if outline.is_none() {
                self.culled_for_rays(|| self.cull_skinned(out, entity_start, skinned));
            }
        }
    }
    /// The colour the stand's glowing outline is drawn in (`Entity.isCurrentlyGlowing`, its
    /// team's colour), then what mods made of it.
    fn stand_outline(&self, id: u32) -> Option<u32> {
        let vanilla = self
            .tracked_entity_glowing(id)
            .then(|| super::glowing::team_color(self.stand_team(id)));
        self.entity_outline(id, TYPE_ID, vanilla)
    }

    /// Copies what stand `a` drew into the outline pass: the vertices in `out` and the
    /// posed jobs. ArmorStandRenderer.getRenderType: a marker's body model affects no outline,
    /// its layers do.
    fn mark_stand_outline(&self, a: &ArmorStand, rgb: u32, drawn: StandOutline, out: &[Vertex]) {
        let StandOutline {
            entity_start,
            body_start,
            body_end,
            first_job,
        } = drawn;
        if a.marker {
            self.mark_outline(&out[entity_start..body_start], rgb);
            self.mark_outline(&out[body_end.0..], rgb);
        } else {
            self.mark_outline(&out[entity_start..], rgb);
        }
        if let Some(first) = first_job {
            let first = if a.marker { body_end.1 } else { first };
            let color = horizon_client::mobs::render::abgr(rgb);
            self.skin_frame.borrow_mut().outline_since(first, color);
        }
    }

    /// The body model of an invisible stand, for its outline.
    fn armor_stand_silhouette(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        out: &mut Vec<Vertex>,
    ) {
        let (Some(model), Some(wood)) = (
            self.stand_model(a),
            self.gui.atlas.sprites.get("entity/armorstand/armorstand"),
        ) else {
            return;
        };
        let (_, drawn) = stand_poses(a, model, hidden);
        horizon_client::mobs::render::put(
            &mut None,
            model,
            base,
            &drawn,
            [wood.u0, wood.v0, wood.u1, wood.v1],
            0.0,
            0xFFFF_FFFF,
            packed,
            0,
            out,
        );
    }

    /// `ArmorStandRenderer.submit` for stand `a` under `base` (its
    /// `setupRotations`): the body, the hand and head items, the armour and
    /// the wings, at packed light `packed`. With `skin`, the stand's own models
    /// (body and armour) are posed on the GPU; items and wings stay here.
    /// Returns where the body model ends: among `out`'s vertices and `skin`'s jobs.
    fn armor_stand_vertices(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        // Simplify Decorations Past: empty hands.
        far: bool,
        // The parts a mod's `render_living_pre` hid.
        hidden: &HiddenParts,
        mut skin: Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) -> (usize, usize) {
        use horizon_client::mobs::render::part_matrix;
        let Some(model) = self.stand_model(a) else {
            return (
                out.len(),
                skin.as_ref().map_or(0, |skin| skin.frame.jobs.len()),
            );
        };
        let (poses, drawn) = stand_poses(a, model, hidden);
        self.armor_stand_body(a, base, &drawn, packed, &mut skin, out);
        let body_end = (
            out.len(),
            skin.as_ref().map_or(0, |skin| skin.frame.jobs.len()),
        );
        if stand_holds_items(a) {
            self.armor_stand_items(
                a,
                &|name| part_matrix(model, base, &poses, name, 0.0),
                packed,
                far,
                skin.as_deref_mut(),
                out,
            );
        }
        self.armor_stand_armor(a, base, packed, &mut skin, out);
        self.armor_stand_wings(a, base, packed, out);
        body_end
    }

    /// The stand's body model, when it and its texture are there to draw.
    fn stand_model(&self, a: &ArmorStand) -> Option<&Arc<Part>> {
        let assets = &self.armor_stand_assets;
        self.gui
            .atlas
            .sprites
            .contains_key("entity/armorstand/armorstand")
            .then_some(())?;
        (if a.small { &assets.small } else { &assets.main }).as_ref()
    }

    /// Whether the stand's model has every part `hidden` names; one it lacks is reported once.
    fn stand_has_parts(&self, a: &ArmorStand, hidden: &HiddenParts) -> bool {
        use horizon_client::mobs::render::{hide_parts, report_unknown_hidden_part};
        let Some(model) = self.stand_model(a) else {
            return true;
        };
        let mut poses = Poses::pooled();
        poses.reset(model);
        hide_parts(&mut poses, hidden, false)
            .inspect_err(|name| report_unknown_hidden_part(TYPE_ID, name))
            .is_ok()
    }

    /// The stand's humanoid parts as its model drew them, for the mods' layers and post hook: the
    /// arms of a stand without `ShowArms` keep their pose and read as not visible, as in vanilla.
    /// None when its model didn't draw (`hidden` is None).
    fn stand_posed_parts(
        &self,
        a: &ArmorStand,
        hidden: Option<&HiddenParts>,
    ) -> Option<mod_api::PosedParts> {
        let (mut poses, _) = stand_poses(a, self.stand_model(a)?, &HiddenParts::default());
        for name in hidden?.names() {
            poses.visible(name, false);
        }
        if !a.show_arms {
            poses.visible("left_arm", false);
            poses.visible("right_arm", false);
        }
        horizon_client::mobs::render::posed_parts(&poses)
    }

    /// `armor_stand_vertices` on the GPU path: the body and the armour are
    /// posed once and pushed again until something they are drawn from changes.
    /// Held and head items, and the wings, are drawn each frame.
    /// Returns where the body model ends, as `armor_stand_vertices` does.
    fn kept_armor_stand(
        &self,
        a: &ArmorStand,
        // Camera-relative position, and `setupRotations` without it.
        (at, local): (glam::Vec3, glam::Mat4),
        packed: u32,
        far: bool,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
        skin: &mut horizon_client::mobs::skin::Skin,
        out: &mut Vec<Vertex>,
    ) -> (usize, usize) {
        let base = glam::Mat4::from_translation(at) * local;
        let Some(model) = self.stand_model(a) else {
            return (out.len(), skin.frame.jobs.len());
        };
        let mut draws = self.stand_draws.borrow_mut();
        let kept = match draws.entry(a.id) {
            Entry::Occupied(e) if e.get().key.matches(a, local, packed, hidden, epoch) => {
                e.into_mut()
            }
            entry => {
                let fresh = self.keep_armor_stand(a, model, local, packed, hidden, epoch, skin);
                entry.insert_entry(fresh).into_mut()
            }
        };
        // A kept draw doesn't resolve its armour again: ask here so a mod's trims stay loaded.
        if kept.key.appearance.is_some() {
            for slot in 2..=5 {
                if let Some(stack) = &a.equipment[slot] {
                    let _ = horizon_client::mobs::render::drawn_armor(5 - slot, stack);
                }
            }
        }
        // A model the GPU path cannot take draws into `out`, so is drawn anew each frame.
        let Some((body, armor)) = &kept.draws else {
            return self.armor_stand_vertices(a, base, packed, far, hidden, Some(skin), out);
        };
        skin.replay(body, at);
        let body_end = (out.len(), skin.frame.jobs.len());
        if stand_holds_items(a) {
            let place = glam::Mat4::from_translation(at);
            let anchor = |name: &str| {
                let i = STAND_ANCHORS.iter().position(|&n| n == name)?;
                kept.anchors[i].map(|m| place * m)
            };
            self.armor_stand_items(a, &anchor, packed, far, Some(&mut *skin), out);
        }
        skin.replay(armor, at);
        if kept.wings {
            self.armor_stand_wings(a, base, packed, out);
        }
        body_end
    }

    fn keep_armor_stand(
        &self,
        a: &ArmorStand,
        model: &Arc<Part>,
        local: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
        skin: &mut horizon_client::mobs::skin::Skin,
    ) -> StandDraw {
        use horizon_client::mobs::render::part_matrix;
        let (poses, drawn) = stand_poses(a, model, hidden);
        let mut unposed = Vec::new();
        let body = skin.record(|skin| {
            let skin = &mut Some(skin);
            self.armor_stand_body(a, local, &drawn, packed, skin, &mut unposed);
        });
        let armor = skin.record(|skin| {
            self.armor_stand_armor(a, local, packed, &mut Some(skin), &mut unposed);
        });
        let mut wings = Vec::new();
        self.armor_stand_wings(a, local, packed, &mut wings);
        StandDraw {
            wings: !wings.is_empty(),
            key: StandKey::new(a, local, packed, hidden, epoch),
            draws: unposed.is_empty().then_some((body, armor)),
            anchors: STAND_ANCHORS.map(|name| {
                stand_holds_items(a)
                    .then(|| part_matrix(model, local, &poses, name, 0.0))
                    .flatten()
            }),
        }
    }

    /// Lets go of kept draws no frame will push again: all of them without the
    /// GPU path, the removed stands' once they pile up.
    pub(in crate::game) fn prune_stand_draws(&self) {
        let mut draws = self.stand_draws.borrow_mut();
        if !self.skinning() || self.armor_stands.is_empty() {
            *draws = Default::default();
        } else if draws.len() > self.armor_stands.len() * 2 + 16 {
            let ids: HashSet<u32> = self.armor_stands.iter().map(|a| a.id).collect();
            draws.retain(|id, _| ids.contains(id));
        }
    }

    /// What every kept stand draw was made from, besides the stand itself.
    fn stand_epoch(&self) -> StandEpoch {
        StandEpoch {
            assets: self.armor_stand_assets.generation,
            atlas: self.gui.atlas.revision,
            sprites: self.gui.atlas.sprites.len(),
            trims: self.trim_slots.generation,
            items: std::ptr::from_ref(self.res.items()) as usize,
            cit: self
                .pack
                .item_renderer
                .cit
                .as_ref()
                .map_or(0, |cit| std::ptr::from_ref(cit) as usize),
            models: self.skin_models.borrow().generation(),
        }
    }

    fn armor_stand_body(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        poses: &Poses,
        packed: u32,
        skin: &mut Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        use horizon_client::mobs::render::put;
        let sprites = &self.gui.atlas.sprites;
        let uv_of = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // A texture's OptiFine emissive overlay. The lock is read per lookup and let go:
        // `wings_geometry` reads it too.
        let glow_of = |texture: &str| {
            let emissive = self
                .res
                .mob_data()
                .emissive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            emissive.overlay(texture).and_then(uv_of)
        };
        let Some(wood) = uv_of("entity/armorstand/armorstand") else {
            return;
        };
        let Some(model) = self.stand_model(a) else {
            return;
        };
        // LivingEntityRenderer.submit: an invisible stand has no body render type, but its
        // layers (held items, custom head, armour) are submitted all the same.
        if !a.invisible {
            put(
                skin,
                model,
                base,
                poses,
                wood,
                0.0,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            if let Some(glow) = glow_of("entity/armorstand/armorstand") {
                let full = horizon_client::mobs::render::FULL_BRIGHT;
                put(
                    skin,
                    model,
                    base,
                    poses,
                    glow,
                    0.0,
                    0xFFFF_FFFF,
                    full,
                    0,
                    out,
                );
            }
        }
    }

    /// HumanoidArmorLayer: head, chest, legs, feet, and their trims.
    fn armor_stand_armor(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        skin: &mut Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        use horizon_client::mobs::render::put;
        let assets = &self.armor_stand_assets;
        let sprites = &self.gui.atlas.sprites;
        let uv_of = |name: &str| sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // A texture's OptiFine emissive overlay. The lock is read per lookup and let go:
        // `wings_geometry` reads it too.
        let glow_of = |texture: &str| {
            let emissive = self
                .res
                .mob_data()
                .emissive
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            emissive.overlay(texture).and_then(uv_of)
        };
        // One pose map for every layer (`reset` keeps its capacity), borrowed from the pool only when worn.
        let mut layer_poses = Option::<horizon_client::mobs::anim::PooledPoses>::None;
        for (slot, layer, worn) in [
            (5usize, "helmet", "head"),
            (4, "chestplate", "chest"),
            (3, "leggings", "legs"),
            (2, "boots", "feet"),
        ] {
            let Some(worn_stack) = &a.equipment[slot] else {
                continue;
            };
            let drawn = horizon_client::mobs::render::drawn_armor(5 - slot, worn_stack);
            let stack: &ItemStack = &drawn;
            // HumanoidArmorLayer.renderArmorPiece: the stack's own
            // `equippable`, drawn when it has an asset and is worn in its slot.
            let Some(asset) = horizon_client::item_sync::equippable(stack, self.res.items())
                .filter(|e| e.slot == worn)
                .and_then(|e| e.asset_id)
            else {
                continue;
            };
            let kind = if layer == "leggings" {
                "humanoid_leggings"
            } else {
                "humanoid"
            };
            let Some(layers) = assets.equipment.get(&asset).and_then(|k| k.get(kind)) else {
                continue;
            };
            let Some(part) = assets.layers.get(&(layer, a.small)) else {
                continue;
            };
            // ArmorStandRenderer's HumanoidArmorLayer: the armour glint when
            // `stack.hasFoil()`, gated on the trim as on a living entity.
            let item_glint = self
                .res
                .items()
                .enchantments
                .props
                .get(&stack.item)
                .and_then(|p| p.glint);
            let trim = assets
                .trim_texture(&asset, kind, stack)
                .and_then(|t| uv_of(&t.sprite()));
            // A mod's trim no pack has leaves the glint on the armour.
            let has_trim = stack.extra.as_ref().and_then(|e| e.trim.as_ref()).is_some()
                && (trim.is_some() || horizon_client::mobs::render::shown_appearance().is_none());
            let (overlay, trim_overlay) = horizon_client::mobs::render::armor_glint_overlays(
                stack.has_foil(item_glint),
                has_trim,
            );
            // ArmorStandArmorModel.setupAnim: the same pose as the stand.
            let lp = layer_poses.get_or_insert_with(Poses::pooled);
            lp.reset(part);
            apply_pose(lp, &a.pose);
            // EquipmentLayerRenderer: every layer of the asset, the leather overlay
            // too; the shader glint goes on the first layer only, and not at
            // all when the piece has a trim (renderShaderGlint).
            let cit = self.cit_worn_rule(Kind::Armor, stack);
            for (i, (texture, undyed)) in layers.iter().enumerate() {
                let Some(uv) = self.armor_layer_rect(cit, &asset, kind, texture) else {
                    continue;
                };
                let color = layer_color(*undyed, Some(stack));
                if color == 0 {
                    continue;
                }
                put(
                    skin,
                    part,
                    base,
                    lp,
                    uv,
                    0.0,
                    color,
                    packed,
                    if i == 0 { overlay } else { 0 },
                    out,
                );
                // The layer's OptiFine emissive overlay, full bright without the glint.
                if let Some(glow) = glow_of(texture) {
                    put(
                        skin,
                        part,
                        base,
                        lp,
                        glow,
                        0.0,
                        color,
                        horizon_client::mobs::render::FULL_BRIGHT,
                        0,
                        out,
                    );
                }
            }
            // EquipmentLayerRenderer: the trim layer over the armour, with
            // the glint when the stack has foil.
            if let Some(trim) = trim {
                put(
                    skin,
                    part,
                    base,
                    lp,
                    trim,
                    0.0,
                    0xFFFF_FFFF,
                    packed,
                    trim_overlay,
                    out,
                );
            }
        }
    }

    fn armor_stand_wings(
        &self,
        a: &ArmorStand,
        base: glam::Mat4,
        packed: u32,
        out: &mut Vec<Vertex>,
    ) {
        // WingsLayer: ArmorStandRenderer adds it after the armour layers. A stand
        // never crouches or glides, so its wings rest folded.
        self.wings_geometry(
            None,
            1.0,
            a.equipment[4].as_ref().map(|s| &*s.item),
            a.equipment[4].as_ref(),
            None,
            a.small,
            base,
            horizon_client::mobs::ElytraAnimation::RESTING,
            false,
            packed,
            self.wings_overlay(a.equipment[4].as_ref()),
            out,
        );
    }
    /// `SmithingScreen`'s armour stand: `updateArmorStandPreview` puts the
    /// result on a stand without its base plate and with its arms, turned to
    /// 210 degrees, and `extractEntityInInventory` draws it at scale 25 in
    /// the box (x0, y0) to (x1, y1), moved up 1 and tilted by `ARMOR_STAND_ANGLE`.
    pub(super) fn draw_smithing_armor_stand(
        &self,
        batch: &mut horizon_client::hud::HudBatch,
        result: Option<&ItemStack>,
        [x0, y0, x1, y1]: [f32; 4],
    ) {
        let mut stand = ArmorStand::new(0, Vec3::ZERO, 210.0);
        stand.no_base_plate = true;
        stand.show_arms = true;
        if let Some(stack) = result {
            let equip = self
                .res
                .items()
                .get(&stack.item)
                .and_then(|i| i.equip_slot.clone());
            stand.equipment[preview_slot(equip.as_deref())] = Some(stack.clone());
        }
        // LivingEntityRenderer: setupRotations (180 - body yaw), the flip and
        // the 1.501 drop, at full light.
        let base = glam::Mat4::from_rotation_y((180.0 - stand.yaw).to_radians())
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
        let mut verts = Vec::new();
        self.armor_stand_vertices(
            &stand,
            base,
            240 | 240 << 8,
            false,
            &HiddenParts::default(),
            None,
            &mut verts,
        );
        // ARMOR_STAND_ANGLE: rotationXYZ(0.43633232, 0, PI).
        let gui =
            glam::Mat4::from_translation(glam::Vec3::new((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0.0))
                * glam::Mat4::from_scale(glam::Vec3::new(25.0, 25.0, -25.0))
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.0, 0.0))
                * glam::Mat4::from_rotation_x(0.436_332_32)
                * glam::Mat4::from_rotation_z(std::f32::consts::PI);
        let glints = super::perspective::preview_glint_quads(&verts, gui, &[], self.glint_frame);
        let quads =
            super::perspective::player_preview_quads(verts, gui, None, &self.gui.atlas.sprites);
        super::perspective::emit_preview(batch, quads, glints, [x0, y0, x1, y1]);
    }
}
/// What one stand drew this frame (`Game::mark_stand_outline`).
struct StandOutline {
    /// Its first vertex, its body model's first, and where the body ends: among the vertices
    /// and the posed jobs.
    entity_start: usize,
    body_start: usize,
    body_end: (usize, usize),
    /// Its first posed job, on the GPU path.
    first_job: Option<usize>,
}

/// A stand's posed body and armour (`Game::kept_armor_stand`).
pub(in crate::game) struct StandDraw {
    key: StandKey,
    /// Body and armour; none when the GPU path could not take them.
    draws: Option<(Retained, Retained)>,
    /// `STAND_ANCHORS` under the matrix without the position.
    anchors: [Option<glam::Mat4>; 3],
    /// Whether the chest item draws wings.
    wings: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct StandEpoch {
    assets: u64,
    atlas: u64,
    sprites: usize,
    trims: u64,
    items: usize,
    cit: usize,
    models: u32,
}

/// Everything a kept draw depends on.
#[derive(PartialEq)]
struct StandKey {
    local: [u32; 16],
    pose: [[u32; 3]; 6],
    packed: u32,
    flags: [bool; 6],
    /// Feet, legs, chest, head.
    worn: [Option<ItemStack>; 4],
    /// What a mod's `render_worn_appearance` replaced in it.
    appearance: Option<std::sync::Arc<mod_api::WornAppearance>>,
    /// The parts a mod hid; none when it hid nothing.
    hidden: Option<HiddenParts>,
    epoch: StandEpoch,
}

impl StandKey {
    fn flags(a: &ArmorStand) -> [bool; 6] {
        [
            a.small,
            a.show_arms,
            a.no_base_plate,
            a.invisible,
            a.equipment[0].is_some(),
            a.equipment[1].is_some(),
        ]
    }

    fn new(
        a: &ArmorStand,
        local: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
    ) -> Self {
        Self {
            local: local.to_cols_array().map(f32::to_bits),
            pose: a.pose.map(|p| p.map(f32::to_bits)),
            packed,
            flags: Self::flags(a),
            worn: std::array::from_fn(|i| a.equipment[i + 2].clone()),
            appearance: horizon_client::mobs::render::shown_appearance(),
            hidden: (!hidden.is_empty()).then_some(*hidden),
            epoch: *epoch,
        }
    }

    fn matches(
        &self,
        a: &ArmorStand,
        local: glam::Mat4,
        packed: u32,
        hidden: &HiddenParts,
        epoch: &StandEpoch,
    ) -> bool {
        self.packed == packed
            && self.epoch == *epoch
            && self
                .hidden
                .as_ref()
                .map_or(hidden.is_empty(), |kept| kept == hidden)
            && self.local == local.to_cols_array().map(f32::to_bits)
            && self.pose == a.pose.map(|p| p.map(f32::to_bits))
            && self.flags == Self::flags(a)
            && (0..4).all(|i| self.worn[i] == a.equipment[i + 2])
            && self.appearance == horizon_client::mobs::render::shown_appearance()
    }
}

/// The parts items hang from.
const STAND_ANCHORS: [&str; 3] = ["right_arm", "left_arm", "head"];

/// Whether a hand or the head holds an item.
fn stand_holds_items(a: &ArmorStand) -> bool {
    a.equipment[0].is_some() || a.equipment[1].is_some() || a.equipment[5].is_some()
}

/// `ArmorStandModel.setupAnim`: the poses items hang from, and the poses the
/// body draws with, its hidden parts scaled away (`visible` only skips drawing).
/// The parts a mod hid (`by_mod`) only leave the body: items still hang from them.
fn stand_poses(
    a: &ArmorStand,
    model: &Part,
    by_mod: &HiddenParts,
) -> (
    horizon_client::mobs::anim::PooledPoses,
    horizon_client::mobs::anim::PooledPoses,
) {
    let mut posed = Poses::pooled();
    posed.reset(model);
    apply_pose(&mut posed, &a.pose);
    let mut drawn = Poses::pooled();
    drawn.copy_from(&posed);
    let mut hide = |name: &str| {
        if drawn.has(name) {
            let pose = drawn.get(name);
            pose[6] = 0.0;
            pose[7] = 0.0;
            pose[8] = 0.0;
        }
    };
    if !a.show_arms {
        hide("left_arm");
        hide("right_arm");
    }
    if a.no_base_plate {
        hide("base_plate");
    }
    for name in by_mod.names() {
        drawn.visible(name, false);
    }
    (posed, drawn)
}

/// The stand's slot (`ArmorStand::SLOTS` order) for an item whose
/// `equippable` slot is `equip` (`SmithingScreen.updateArmorStandPreview`):
/// worn in a head, chest, legs or feet slot, else (no `equippable`, or any
/// other slot: main hand, off hand, body, saddle) held in the left hand.
fn preview_slot(equip: Option<&str>) -> usize {
    match equip {
        Some("feet") => 2,
        Some("legs") => 3,
        Some("chest") => 4,
        Some("head") => 5,
        _ => 1,
    }
}
/// The `Pose` rotations on the parts of an armor stand model or its armor
/// (`ArmorStandArmorModel.setupAnim`); the body also turns the sticks.
fn apply_pose(poses: &mut Poses, pose: &[[f32; 3]; 6]) {
    let parts: [&[&str]; 6] = [
        &["head"],
        &[
            "body",
            "right_body_stick",
            "left_body_stick",
            "shoulder_stick",
        ],
        &["left_arm"],
        &["right_arm"],
        &["left_leg"],
        &["right_leg"],
    ];
    for (names, rotation) in parts.into_iter().zip(pose) {
        for name in names {
            if poses.has(name) {
                let part = poses.get(name);
                part[3] = rotation[0].to_radians();
                part[4] = rotation[1].to_radians();
                part[5] = rotation[2].to_radians();
            }
        }
    }
}
/// What `Equippable.swapWithEquipmentSlot` leaves once it has passed its
/// checks: the piece worn in the slot, the hand, and the old piece bound for
/// the inventory.
#[derive(Debug, PartialEq)]
struct ArmorSwap {
    worn: ItemStack,
    hand: Option<ItemStack>,
    to_inventory: Option<ItemStack>,
}
/// `Equippable.swapWithEquipmentSlot` after its checks. A single item swaps
/// with the worn piece: the hand gets the worn piece (`copyAndClear`), or
/// keeps the item in creative when nothing was worn; creative wears a copy
/// (`copy` instead of `copyAndClear`). From a larger stack one item is worn
/// (`consumeAndReturn`, which takes none in creative) and the worn piece goes
/// to the inventory.
fn swap_with_equipment_slot(
    stack: &ItemStack,
    current: Option<ItemStack>,
    creative: bool,
) -> ArmorSwap {
    let one = ItemStack {
        count: 1,
        ..stack.clone()
    };
    if stack.count <= 1 {
        let hand = match current {
            Some(old) => Some(old),
            None if creative => Some(stack.clone()),
            None => None,
        };
        return ArmorSwap {
            worn: one,
            hand,
            to_inventory: None,
        };
    }
    let mut held = stack.clone();
    if !creative {
        held.count -= 1;
    }
    ArmorSwap {
        worn: one,
        hand: Some(held),
        to_inventory: current,
    }
}
/// `Equippable.swapWithEquipmentSlot`'s armour slot for `stack`: the slot of
/// the stack's own `equippable` component (a saved one, or the server's patch),
/// else its item's, whatever else the component holds, and only while it is
/// swappable and `canBeEquippedBy` the player. `tags` are the entity type tags
/// a `#tag` in `allowed_entities` names, `builtin` the registries a server's
/// patch names entity types by.
pub(super) fn hand_equip_slot(
    stack: &ItemStack,
    items: &crate::items::Items,
    tags: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    builtin: Option<&horizon_protocol::registry::Builtin>,
) -> Option<(usize, &'static str)> {
    let equippable = horizon_client::item_sync::equippable(stack, items)?;
    // Item.use swaps only a swappable component; Player.canUseSlot holds for
    // every armour slot, and canBeEquippedBy reads allowed_entities.
    if !equippable.swappable
        || !horizon_client::item_sync::equippable_allows(
            stack,
            items,
            "minecraft:player",
            tags,
            builtin,
        )
    {
        return None;
    }
    Some(match equippable.slot.as_str() {
        "head" => (0, "head"),
        "chest" => (1, "chest"),
        "legs" => (2, "legs"),
        "feet" => (3, "feet"),
        _ => return None,
    })
}

/// The `ArmorStand.equipment` index `ArmorStand.interact` puts `stack` in:
/// the stack's own `equippable` slot, else the main hand.
fn stand_slot(items: &crate::items::Items, stack: &ItemStack) -> usize {
    match horizon_client::item_sync::equippable_slot(stack, items).as_deref() {
        Some("feet") => 2,
        Some("legs") => 3,
        Some("chest") => 4,
        Some("head") => 5,
        Some("offhand") => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod stack_equip_tests {
    use super::stand_slot;
    use horizon_client::items::{ItemInfo, ItemStack, Items};
    use horizon_core::nbt::Tag;
    use std::collections::{HashMap, HashSet};

    /// `hand_equip_slot` with no entity type tags and no server.
    fn hand_equip_slot(stack: &ItemStack, items: &Items) -> Option<(usize, &'static str)> {
        super::hand_equip_slot(stack, items, &HashMap::new(), None)
    }

    fn with_equippable(fields: Vec<(&str, Tag)>) -> ItemStack {
        let mut stack = ItemStack::new("minecraft:stick", 1);
        stack
            .data_mut()
            .set_other("minecraft:equippable", Some(Tag::compound(fields)));
        stack
    }

    /// A stack's own `equippable` slot, not its item type's, decides where a
    /// right-click wears it; a removed component wears nowhere.
    #[test]
    fn the_hands_armour_slot_comes_from_the_stacks_equippable() {
        let items = Items::for_tests(Default::default());
        let helmet = with_equippable(vec![("slot", Tag::String("head".into()))]);
        assert_eq!(hand_equip_slot(&helmet, &items), Some((0, "head")));
        assert_eq!(
            hand_equip_slot(
                &with_equippable(vec![("slot", Tag::String("chest".into()))]),
                &items
            ),
            Some((1, "chest"))
        );
        let unsupported = with_equippable(vec![("slot", Tag::String("mainhand".into()))]);
        assert_eq!(hand_equip_slot(&unsupported, &items), None);
        let unswappable = with_equippable(vec![
            ("slot", Tag::String("head".into())),
            ("swappable", Tag::Byte(0)),
        ]);
        assert_eq!(hand_equip_slot(&unswappable, &items), None);

        // The item's own component answers while the stack removes it.
        let mut items = Items::for_tests(Default::default());
        std::sync::Arc::make_mut(&mut items.items).insert(
            "minecraft:iron_helmet".into(),
            ItemInfo {
                equip_slot: Some("head".into()),
                ..Default::default()
            },
        );
        let mut removed = ItemStack::new("minecraft:iron_helmet", 1);
        removed.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(hand_equip_slot(&removed, &items), None);
    }

    /// `Equippable.swapWithEquipmentSlot` reads only the component's slot,
    /// `swappable` and `allowed_entities`: a stick's own component with an
    /// equip sound wears it, a helmet's moved to the chest goes there, and
    /// `allowed_entities` leaving the player out (an id, a list, a `#tag`)
    /// passes (#20737).
    #[test]
    fn a_right_click_wears_any_component_shape_the_player_is_allowed() {
        let mut items = Items::for_tests(Default::default());
        std::sync::Arc::make_mut(&mut items.items).insert(
            "minecraft:diamond_helmet".into(),
            ItemInfo {
                equip_slot: Some("head".into()),
                ..Default::default()
            },
        );
        let hat = with_equippable(vec![
            ("slot", Tag::String("head".into())),
            (
                "equip_sound",
                Tag::String("minecraft:item.armor.equip_gold".into()),
            ),
        ]);
        assert_eq!(hand_equip_slot(&hat, &items), Some((0, "head")));

        let helmet = |fields: Vec<(&str, Tag)>| {
            let mut stack = ItemStack::new("minecraft:diamond_helmet", 1);
            stack
                .data_mut()
                .set_other("minecraft:equippable", Some(Tag::compound(fields)));
            stack
        };
        let moved = helmet(vec![
            ("slot", Tag::String("chest".into())),
            ("asset_id", Tag::String("minecraft:diamond".into())),
        ]);
        assert_eq!(hand_equip_slot(&moved, &items), Some((1, "chest")));

        let head = || ("slot", Tag::String("head".into()));
        let only = |allowed: Tag| helmet(vec![head(), ("allowed_entities", allowed)]);
        let zombie = || Tag::String("minecraft:zombie".into());
        let player = || Tag::String("player".into());
        assert_eq!(hand_equip_slot(&only(zombie()), &items), None);
        assert_eq!(hand_equip_slot(&only(Tag::List(vec![])), &items), None);
        assert_eq!(
            hand_equip_slot(&only(Tag::List(vec![zombie(), player()])), &items),
            Some((0, "head"))
        );
        let tags = HashMap::from([(
            "minecraft:wearers".to_owned(),
            HashSet::from(["minecraft:player".to_owned()]),
        )]);
        let wearers = only(Tag::String("#wearers".into()));
        assert_eq!(hand_equip_slot(&wearers, &items), None);
        assert_eq!(
            super::hand_equip_slot(&wearers, &items, &tags, None),
            Some((0, "head"))
        );
    }

    /// `ArmorStand.interact` puts a stack in the slot its `equippable` names,
    /// not the one its item type names.
    #[test]
    fn an_armor_stands_slot_comes_from_the_stacks_equippable() {
        let items = Items::for_tests(Default::default());
        assert_eq!(
            stand_slot(
                &items,
                &with_equippable(vec![("slot", Tag::String("feet".into()))])
            ),
            2
        );
        assert_eq!(
            stand_slot(
                &items,
                &with_equippable(vec![("slot", Tag::String("offhand".into()))])
            ),
            1
        );
        assert_eq!(stand_slot(&items, &ItemStack::new("minecraft:stick", 1)), 0);
        let mut removed = ItemStack::new("minecraft:stick", 1);
        removed.data_mut().set_other(
            "!minecraft:equippable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        assert_eq!(stand_slot(&items, &removed), 0);
    }
}

/// `Equippable.swapWithEquipmentSlot`'s answer: the swap (`SUCCESS`), a
/// refusal (`FAIL`, which does not consume the click, so `startUseItem` still
/// gives the other hand its turn), or nothing to swap (`PASS`).
enum EquipUse {
    Swapped,
    Refused,
    Pass,
}
impl Game<'_> {
    /// `Equippable.swapWithEquipmentSlot`'s answer, without the swing.
    fn equip_from_hand_use(&mut self, stack: &ItemStack) -> EquipUse {
        let builtin = self.remote.as_ref().map(|r| &*r.builtin);
        let tags = &world_stations!(self).enchantments.entity_tags;
        let Some((index, slot)) = hand_equip_slot(stack, self.items(), tags, builtin) else {
            return EquipUse::Pass;
        };
        let current = self.armor[index].clone();
        // PREVENT_ARMOR_CHANGE (Curse of Binding) outside creative, or the same item.
        if current.as_ref().is_some_and(|c| {
            (world_stations!(self).enchantments.prevents_armor_change(c) && !self.creative)
                || c.same_item_same_components(stack)
        }) {
            return EquipUse::Refused;
        }
        // Counted on the server only, before the swap.
        if self.remote.is_none() {
            self.award_stat("used", &stack.item, 1);
        }
        let swap = swap_with_equipment_slot(stack, current, self.creative);
        self.armor[index] = Some(swap.worn.clone());
        // Player.setItemSlot: onEquipItem plays the equip sound.
        self.player_equipped(slot, Some(&swap.worn));
        *self.held_mut() = swap.hand;
        // Inventory.add, else Player.drop (in creative a full inventory
        // takes it anyway: hasInfiniteMaterials empties the stack).
        if let Some(old) = swap.to_inventory
            && let Some(rest) = self.add_stack_to_inventory(old)
            && !self.creative
            // Player.drop is the server's on a client: it spawns the item.
            && self.remote.is_none()
            && let Some(eye) = self.eye_position()
        {
            // Player.drop(stack, false): thrown from the eyes, no thrower.
            self.throw_from_eyes(rest, eye, false, false);
        }
        // The attribute modifiers of a worn piece come from the server's
        // ClientboundUpdateAttributesPacket on a client.
        if self.remote.is_none() {
            self.apply_equipment();
        }
        EquipUse::Swapped
    }

    /// `Equippable.swapWithEquipmentSlot`: right-clicking armor swaps it into
    /// its slot (the worn piece comes back to the hand). It runs on a client
    /// too (`Item.use`), as the prediction the server's slot packets confirm.
    #[allow(dead_code)] // the mod API's point; `equip_use` is what the game calls
    pub(super) fn equip_from_hand(&mut self, stack: &ItemStack) -> bool {
        match self.equip_from_hand_use(stack) {
            EquipUse::Swapped => {
                self.swing_arm();
                true
            }
            EquipUse::Refused => true,
            EquipUse::Pass => false,
        }
    }

    /// `Item.use`'s equippable branch as `Minecraft.startUseItem` sees it:
    /// whether the click ends at this hand. `Equippable.swapWithEquipmentSlot`'s
    /// SUCCESS swings; its FAIL does not consume the click, so the other hand
    /// still gets its turn. `None` when the item has no swap to try (PASS).
    pub(super) fn equip_use(&mut self, stack: &ItemStack) -> Option<bool> {
        match self.equip_from_hand_use(stack) {
            EquipUse::Swapped => {
                self.swing_arm();
                Some(true)
            }
            EquipUse::Refused => Some(false),
            EquipUse::Pass => None,
        }
    }
}
impl Game<'_> {
    /// `ItemInHandLayer` and `CustomHeadLayer` of an armour stand: the hand
    /// items in the third-person contexts, and a non-armour head item on the
    /// head (`translateToHead`: down a quarter, turned, 0.625 scale). With
    /// `skin`, items that can are posed on the GPU with the stand.
    fn armor_stand_items(
        &self,
        a: &ArmorStand,
        // The posed matrix of a part by name (`STAND_ANCHORS`).
        anchor: &dyn Fn(&str) -> Option<glam::Mat4>,
        light: u32,
        far: bool,
        mut skin: Option<&mut horizon_client::mobs::skin::Skin>,
        out: &mut Vec<Vertex>,
    ) {
        let lights = horizon_client::block_entity_render::diffuse_lights(self.nether_lighting());
        let mut submit = |state: &horizon_client::item_render::ItemRenderState,
                          pose: glam::Mat4,
                          out: &mut Vec<Vertex>| {
            let on_gpu = skin
                .as_deref_mut()
                .is_some_and(|skin| self.skin_item(state, pose, light, lights, skin));
            if !on_gpu {
                self.submit_item_world(state, pose, light, out);
            }
        };
        use horizon_assets::item_model::DisplayContext;
        let owner = super::item_draw::owner_at(
            [a.position.x, a.position.y, a.position.z],
            a.yaw,
            "minecraft:armor_stand",
        );
        // `useBabyOffset`: small stands use the baby hand offsets.
        let (ox, oy, oz) = if a.small {
            (0.0, 1.0, -4.5)
        } else {
            (1.0, 2.0, -10.0)
        };
        for (slot, left, context) in [
            (0usize, false, DisplayContext::ThirdPersonRightHand),
            (1, true, DisplayContext::ThirdPersonLeftHand),
        ] {
            let Some(stack) = a.equipment[slot].as_ref().filter(|_| !far) else {
                continue;
            };
            let arm = if left { "left_arm" } else { "right_arm" };
            let Some(hand) = anchor(arm) else {
                continue;
            };
            let pose = hand
                * glam::Mat4::from_rotation_x((-90.0f32).to_radians())
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_translation(glam::Vec3::new(
                    if left { -ox } else { ox } / 16.0,
                    oy / 16.0,
                    oz / 16.0,
                ));
            let seed = a.id as i32 + if left { 1 } else { 2 };
            // OptiFine CIT `hand=off` rules: slot 1 is the off hand.
            let state = if left {
                self.resolve_item_in_hand(stack, context, Some(&owner), seed, Hand::Off)
            } else {
                self.resolve_item(stack, context, Some(&owner), seed)
            };
            submit(&state, pose, out);
        }
        // A mod's appearance for the head slot (`render_worn_appearance`).
        let head_stack = a.equipment[5]
            .as_ref()
            .map(|stack| horizon_client::mobs::render::drawn_armor(0, stack));
        // `CustomHeadLayer`: a worn skull draws the skull model.
        if let Some(stack) = head_stack.as_deref()
            && let Some(kind) = skull_kind(&stack.item)
            && let Some(head) = anchor("head")
        {
            let pose = head * glam::Mat4::from_scale(glam::Vec3::splat(1.1875));
            let special = horizon_assets::item_model::SpecialModel {
                kind: if kind == "player" {
                    horizon_assets::item_model::SpecialKind::PlayerHead
                } else {
                    horizon_assets::item_model::SpecialKind::Head {
                        kind: kind.to_owned(),
                        texture: None,
                        animation: 0.0,
                    }
                },
            };
            let mut sink = horizon_client::item_render::WorldSink {
                out,
                light,
                lights: Some(horizon_client::block_entity_render::diffuse_lights(
                    self.nether_lighting(),
                )),
                glint: self.glint(),
                tier: 0,
                core: self.gui.atlas.core_models(),
            };
            let profile = self.worn_head_profile(kind, stack);
            self.pack.item_renderer.submit_special(
                &special,
                profile.as_deref().unwrap_or(&serde_json::Value::Null),
                false,
                pose,
                &self.gui.atlas.sprites,
                &self.item_host(),
                &mut sink,
            );
            return;
        }
        // A head item that is not worn armour.
        if let Some(stack) = head_stack.as_deref()
            && !horizon_client::item_sync::equippable(stack, self.res.items())
                .is_some_and(|e| e.asset_id.is_some() && e.slot == "head")
            && let Some(head) = anchor("head")
        {
            let pose = head
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0))
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625));
            // `updateForLiving`: seeded by the entity id plus HEAD's ordinal.
            let state =
                self.resolve_item(stack, DisplayContext::Head, Some(&owner), a.id as i32 + 5);
            submit(&state, pose, out);
        }
    }
}
/// `ArmorStand.getBbWidth` and `getBbHeight`: a marker has no box, a small stand is half size.
fn stand_box(a: &ArmorStand) -> (f32, f32) {
    a.box_size()
}
/// `AbstractSkullBlock.getType` of a skull item.
pub(super) fn skull_kind(item: &str) -> Option<&'static str> {
    Some(match item {
        "minecraft:skeleton_skull" => "skeleton",
        "minecraft:wither_skeleton_skull" => "wither_skeleton",
        "minecraft:zombie_head" => "zombie",
        "minecraft:creeper_head" => "creeper",
        "minecraft:dragon_head" => "dragon",
        "minecraft:piglin_head" => "piglin",
        "minecraft:player_head" => "player",
        _ => return None,
    })
}

impl Game<'_> {
    /// The armor stands a mob's `getEntitiesOfClass(LivingEntity.class)` can pick
    /// ([`horizon_client::mobs::MobWorld::armor_stands`]): `canBeSeenByAnyone` leaves out an
    /// invisible stand and a marker, and `canBeSeenAsEnemy` an invulnerable one.
    pub(in crate::game) fn armor_stand_targets(
        &self,
    ) -> Vec<(u32, horizon_client::mobs::TargetInfo)> {
        self.armor_stands
            .iter()
            .filter(|a| !a.invisible && !a.marker && a.health > 0.0)
            .map(|a| {
                let bounds = a.bounds();
                // `getEyeY`: the type's eye height (half size for a small stand), times its scale.
                let eye = a.probe_dimensions().2 as f32 * a.scale;
                let target = horizon_client::mobs::TargetInfo {
                    position: a.position,
                    eye_y: a.position.y + f64::from(eye),
                    bounds,
                    hitbox: bounds,
                    alive: true,
                    // `Entity.isInvulnerable`: the `Invulnerable` flag, or a hurt's window still
                    // open (`isTemporarilyInvulnerable`, `invulnerableTime > 0`).
                    can_be_seen_as_enemy: {
                        let (flag, window) = self.saved_invulnerability(a.id);
                        !flag && window <= 0
                    },
                    is_player: false,
                    creative: false,
                    passenger: a.vehicle.is_some(),
                };
                (a.id, target)
            })
            .collect()
    }
    /// The end of `LivingEntity.knockback` for armor stand `id`, with what the native hook
    /// left of the push: its `knockback_resistance` (netherite it wears) scales the strength,
    /// then the stand keeps half its motion and takes the push, upward too when on the ground.
    pub(in crate::game) fn knock_armor_stand(
        &mut self,
        id: u32,
        knock: horizon_client::health::Knock,
    ) {
        let catalog = self.motion.attributes.clone();
        let Some(a) = self.armor_stands.iter().find(|a| a.id == id) else {
            return;
        };
        let resistance = a
            .live
            .read(
                &catalog,
                "minecraft:armor_stand",
                "minecraft:knockback_resistance",
                horizon_world::attribute_map::ValueKind::Computed,
                Vec::new,
            )
            .unwrap_or(0.0);
        let power = knock.strength * (1.0 - resistance);
        if power <= 0.0 {
            return;
        }
        let (mut xd, mut zd) = (knock.x, knock.z);
        while xd * xd + zd * zd < f64::from(1.0e-5_f32) {
            let r = &mut self.world.random;
            xd = (r.next_double() - r.next_double()) * 0.01;
            zd = (r.next_double() - r.next_double()) * 0.01;
        }
        let len = (xd * xd + zd * zd).sqrt();
        if let Some(s) = self.armor_stands.iter_mut().find(|s| s.id == id) {
            s.velocity = Vec3::new(
                s.velocity.x / 2.0 - xd / len * power,
                if s.on_ground {
                    (s.velocity.y / 2.0 + power).min(0.4)
                } else {
                    s.velocity.y
                },
                s.velocity.z / 2.0 - zd / len * power,
            );
        }
    }
}

/// `ArmorStand.ignoreExplosion` (an invisible stand), and `hurtServer`
/// refusing an invisible or marker stand: such a stand outlasts any blast.
pub(super) fn spared_by_blast(a: &ArmorStand) -> bool {
    a.invisible || a.marker
}

/// `ArmorStand.brokenByAnything`: the equipment, less what curse of vanishing
/// keeps (`PREVENT_EQUIPMENT_DROP`), popped at `blockPosition().above()`.
fn broken_armor_stand_equipment(
    a: ArmorStand,
    enchantments: &horizon_items::enchant::Enchantments,
) -> ([i32; 3], Vec<ItemStack>) {
    let pos = [
        a.position.x.floor() as i32,
        a.position.y.floor() as i32 + 1,
        a.position.z.floor() as i32,
    ];
    let drops = a
        .equipment
        .into_iter()
        .flatten()
        .filter(|stack| !enchantments.has_component(stack, "minecraft:prevent_equipment_drop"))
        .collect();
    (pos, drops)
}
/// `LivingEntity.getEquipmentSlotForItem` through `ArmorStand.canUseSlot`:
/// a disabled equippable slot is replaced by MAINHAND (index 0).
fn usable_equipment_slot(stand: &ArmorStand, wanted: usize) -> usize {
    if wanted != 0 && stand.is_disabled(wanted) {
        0
    } else {
        wanted
    }
}

#[cfg(test)]
#[path = "armor_stands/burn_drop_tests.rs"]
mod burn_drop_tests;
#[cfg(test)]
#[path = "armor_stands/death_time_tests.rs"]
mod death_time_tests;
#[cfg(test)]
#[path = "armor_stands/hit_event_tests.rs"]
mod hit_event_tests;
#[cfg(test)]
#[path = "armor_stands/living_counters_tests.rs"]
mod living_counters_tests;
#[cfg(test)]
#[path = "armor_stands/swap_tests.rs"]
mod swap_tests;
#[cfg(test)]
mod push_tests {
    use super::super::minecarts::{CartKind, Minecart};
    use super::*;

    fn boxes(kind: CartKind, cart_at: Vec3) -> (Aabb, Aabb) {
        let stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        let cart = Minecart::new(2, kind, cart_at);
        (stand.bounds(), cart.bounds())
    }

    #[test]
    fn a_rideable_minecart_inside_the_0_2_gate_is_shoved() {
        // 0.25² is inside the 0.2 gate; 0.5² is not. The function's Some/None is the check.
        let near = Vec3::new(0.25, 0.0, 0.0);
        let far = Vec3::new(0.5, 0.0, 0.0);
        let (stand_box, cart_box) = boxes(CartKind::Rideable, near);
        let shove = armor_stand_cart_shove(
            Vec3::ZERO,
            stand_box,
            near,
            cart_box,
            CartKind::Rideable,
            false,
        )
        .expect("a rideable cart 0.25 away is shoved");
        // AbstractMinecart.push: gap 0.25, length 0.25, pow capped at 1, then 0.1F * 0.5.
        // The cart moves east, away from the stand; the stand takes a quarter west.
        let scale = f64::from(0.1_f32) * 0.5;
        assert_eq!(shove.cart_x, scale);
        assert_eq!(shove.cart_z, 0.0);
        assert_eq!(shove.stand_x, -scale / 4.0);
        assert_eq!(shove.stand_z, 0.0);

        let (stand_box, cart_box) = boxes(CartKind::Rideable, far);
        assert!(
            armor_stand_cart_shove(
                Vec3::ZERO,
                stand_box,
                far,
                cart_box,
                CartKind::Rideable,
                false
            )
            .is_none(),
            "past 0.2 the cart stays"
        );
        for kind in [
            CartKind::Chest,
            CartKind::Hopper,
            CartKind::Furnace,
            CartKind::Tnt,
            CartKind::CommandBlock,
            CartKind::Spawner,
        ] {
            let (stand_box, cart_box) = boxes(kind, near);
            assert!(
                armor_stand_cart_shove(Vec3::ZERO, stand_box, near, cart_box, kind, false)
                    .is_none(),
                "{} is not a rideable minecart",
                kind.id()
            );
        }
        let (stand_box, cart_box) = boxes(CartKind::Rideable, near);
        assert!(
            armor_stand_cart_shove(
                Vec3::ZERO,
                stand_box,
                near,
                cart_box,
                CartKind::Rideable,
                true
            )
            .is_none(),
            "a cart does not shove the stand riding it"
        );
    }
}
#[cfg(test)]
mod layer_color_tests {
    use super::*;
    #[test]
    fn the_smithing_preview_wears_armour_and_holds_the_rest_in_its_off_hand() {
        assert_eq!(preview_slot(Some("head")), 5);
        assert_eq!(preview_slot(Some("chest")), 4);
        assert_eq!(preview_slot(Some("legs")), 3);
        assert_eq!(preview_slot(Some("feet")), 2);
        // A netherite sword has no equippable slot; a saddle or a
        // main-hand item falls to the same default branch.
        for other in [
            None,
            Some("mainhand"),
            Some("offhand"),
            Some("body"),
            Some("saddle"),
        ] {
            assert_eq!(preview_slot(other), 1);
        }
    }

    #[test]
    fn a_dyed_stack_overrides_the_undyed_leather_colour() {
        let mut dyed = ItemStack::new("minecraft:leather_helmet", 1);
        dyed.data_mut().dyed_color = Some(0x1E_90FF);
        // Dyed blue, R and B swapped into the renderer's order, opaque.
        assert_eq!(layer_color(Some(0xA06540), Some(&dyed)), 0xFFFF_901E);
        // An undyed stack keeps the asset's brown.
        let plain = ItemStack::new("minecraft:leather_helmet", 1);
        assert_eq!(layer_color(Some(0xA06540), Some(&plain)), 0xFF40_65A0);
        // No dye and no undyed colour: white.
        assert_eq!(layer_color(None, Some(&plain)), 0xFFFF_FFFF);
        // A layer that isn't dyeable stays white even on a dyed stack.
        assert_eq!(layer_color(None, Some(&dyed)), 0xFFFF_FFFF);
    }
}

/// `HumanoidArmorLayer` for a mob's equipment: the texture comes from the worn
/// stack's `equippable` asset and the equipment table, never from the item's id.
#[cfg(test)]
mod worn_equipment_tests {
    use super::*;
    use horizon_client::items::Items;
    use horizon_client::mobs::MobType;
    use horizon_core::nbt::Tag;
    use horizon_items::equipment::CHEST;

    /// The equipment table the tests resolve against, built here: two assets
    /// with the same layers under different names, iron's three layer types
    /// and leather's dyeable pair.
    pub(super) fn assets() -> ArmorStandAssets {
        use horizon_assets::resource_source::Resource;
        let json = |layers: &str| Resource::bytes(format!(r#"{{"layers":{layers}}}"#).into_bytes());
        ArmorStandAssets::load(
            &horizon_assets::resource_source::ResourceSource::indexed(
                std::collections::BTreeMap::from([
                    (
                        "assets/minecraft/equipment/red.json".into(),
                        json(r#"{"humanoid":[{"texture":"minecraft:red"}]}"#),
                    ),
                    (
                        "assets/minecraft/equipment/blue.json".into(),
                        json(r#"{"humanoid":[{"texture":"minecraft:blue"}]}"#),
                    ),
                    (
                        "assets/minecraft/equipment/iron.json".into(),
                        json(
                            r#"{"humanoid":[{"texture":"minecraft:iron"}],
                                "humanoid_leggings":[{"texture":"minecraft:iron"}],
                                "humanoid_baby":[{"texture":"minecraft:iron"}]}"#,
                        ),
                    ),
                    (
                        "data/minecraft/trim_pattern/coast.json".into(),
                        Resource::bytes(br#"{"asset_id":"minecraft:coast"}"#.to_vec()),
                    ),
                    (
                        "data/minecraft/trim_material/gold.json".into(),
                        Resource::bytes(
                            br#"{"palette_id":"minecraft:trims/color_palettes/gold"}"#.to_vec(),
                        ),
                    ),
                    (
                        "assets/minecraft/equipment/leather.json".into(),
                        json(
                            r#"{"humanoid_baby":[
                                {"texture":"minecraft:leather",
                                 "dyeable":{"color_when_undyed":10511680}},
                                {"texture":"minecraft:leather_overlay"}],
                                "horse_body":[
                                {"texture":"minecraft:leather",
                                 "dyeable":{"color_when_undyed":-6265536}},
                                {"texture":"minecraft:leather_overlay"}]}"#,
                        ),
                    ),
                    (
                        "assets/minecraft/equipment/armadillo_scute.json".into(),
                        json(
                            r#"{"wolf_body":[
                                {"texture":"minecraft:armadillo_scute"},
                                {"texture":"minecraft:armadillo_scute_overlay",
                                 "dyeable":{}}]}"#,
                        ),
                    ),
                    (
                        "assets/minecraft/equipment/red_carpet.json".into(),
                        json(r#"{"llama_body":[{"texture":"minecraft:red"}]}"#),
                    ),
                    (
                        "assets/minecraft/equipment/gold.json".into(),
                        json(
                            r#"{"horse_body":[{"texture":"minecraft:gold"}],
                                "nautilus_body":[{"texture":"minecraft:gold"}]}"#,
                        ),
                    ),
                ]),
            ),
            None,
        )
    }
    /// A husk built here, without the prepared resources a test machine may not have:
    /// its own model, and the baby one the renderer picks while it is a baby.
    pub(super) fn husk() -> Mob {
        let model = Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        });
        let mut kind = MobType {
            shadow: None,
            id: "minecraft:husk".into(),
            species: Species::Husk,
            width: 0.6,
            height: 1.95,
            eye_height: 1.74,
            category: "monster".into(),
            max_health: 20.0,
            speed: 0.23,
            flying_speed: 0.02,
            attack_damage: 3.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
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
            ambient_interval: 120,
            flags: Default::default(),
            model: model.clone(),
            layers: Default::default(),
            texture: "entity/zombie/husk".into(),
            brain: horizon_client::mobs::Brain::Passive,
            anim: horizon_client::mobs::Anim::Humanoid { zombie_arms: true },
            sounds: ["", "", ""],
            sound_overrides: Default::default(),
            food: Default::default(),
            tempt: Default::default(),
            passenger_attachments: Default::default(),
        };
        kind.layers.insert("husk_baby#main".into(), model);
        Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0)
    }
    /// A stack wearing `asset` in `slot` when it has one (`None`: the component
    /// names the slot but no asset, as `carved_pumpkin`'s does).
    pub(super) fn worn(item: &str, slot: &str, asset: Option<&str>) -> ItemStack {
        let mut stack = ItemStack::new(item, 1);
        let mut fields = vec![("slot", Tag::String(slot.into()))];
        if let Some(asset) = asset {
            fields.push(("asset_id", Tag::String(asset.into())));
        }
        stack
            .data_mut()
            .set_other("minecraft:equippable", Some(Tag::compound(fields)));
        stack
    }
    /// The textures the renderer draws for `m`'s worn equipment, in draw order.
    fn textures(m: &Mob, assets: &ArmorStandAssets) -> Vec<String> {
        let items = Items::for_tests(Default::default());
        let worn = worn_equipment_layers(m, &items, assets);
        horizon_client::mobs::render::layers(m, 0.0, &worn)
            .iter()
            .map(|layer| layer.texture.to_string())
            .collect()
    }
    /// Two identical iron chestplates draw the asset their stack names, and a
    /// stack whose `equippable` has no asset draws no layer at all.
    #[test]
    fn the_worn_texture_comes_from_the_stacks_equippable_asset() {
        let assets = assets();
        let mut m = husk();
        let mut red = husk();
        red.extra.equipment.set(
            CHEST,
            Some(worn(
                "minecraft:iron_chestplate",
                "chest",
                Some("minecraft:red"),
            )),
        );
        let mut blue = husk();
        blue.extra.equipment.set(
            CHEST,
            Some(worn(
                "minecraft:iron_chestplate",
                "chest",
                Some("minecraft:blue"),
            )),
        );
        assert_eq!(textures(&red, &assets), ["entity/equipment/humanoid/red"]);
        assert_eq!(textures(&blue, &assets), ["entity/equipment/humanoid/blue"]);
        // `HumanoidArmorLayer.shouldRender`: an asset is required.
        m.extra
            .equipment
            .set(CHEST, Some(worn("minecraft:carved_pumpkin", "chest", None)));
        assert!(textures(&m, &assets).is_empty());
    }
    /// `EquipmentLayerRenderer.renderLayers`: a mob's trimmed armour draws the
    /// trim over its layers, white, on the slot's model; a baby's
    /// `humanoid_baby` layers draw none (#20884).
    #[test]
    fn a_mobs_trimmed_armour_draws_the_trim_over_it_except_on_a_baby() {
        use horizon_items::equipment::LEGS;
        let assets = assets();
        let mut m = husk();
        let mut chest = worn("minecraft:iron_chestplate", "chest", Some("minecraft:iron"));
        chest.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
        let mut legs = worn("minecraft:iron_leggings", "legs", Some("minecraft:iron"));
        legs.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
        m.extra.equipment.set(CHEST, Some(chest));
        m.extra.equipment.set(LEGS, Some(legs));
        let gold = "minecraft:trims/color_palettes/gold";
        assert_eq!(
            textures(&m, &assets),
            [
                "entity/equipment/humanoid/iron".to_owned(),
                format!("horizon/trim/minecraft:trims/entity/humanoid/coast/{gold}"),
                "entity/equipment/humanoid_leggings/iron".to_owned(),
                format!("horizon/trim/minecraft:trims/entity/humanoid_leggings/coast/{gold}"),
            ]
        );
        let items = Items::for_tests(Default::default());
        let worn = worn_equipment_layers(&m, &items, &assets);
        let layers = horizon_client::mobs::render::layers(&m, 0.0, &worn);
        assert_eq!(layers[1].color, 0xFFFF_FFFF);
        assert_eq!(&*layers[1].model, "husk#chestplate");
        m.extra.age = -24000;
        assert_eq!(
            textures(&m, &assets),
            [
                "entity/equipment/humanoid_baby/iron",
                "entity/equipment/humanoid_baby/iron",
            ]
        );
    }
    /// Spawned equipment (`equip_stack`, as in the trial-chamber equipment
    /// table) keeps the plain item on the mob, its trim and enchantments only
    /// in the gear store: the trim still draws over the armour.
    #[test]
    fn a_spawned_mobs_store_only_trim_still_draws() {
        let assets = assets();
        let mut m = husk();
        let chest = worn("minecraft:iron_chestplate", "chest", Some("minecraft:iron"));
        m.extra.equipment.set(CHEST, Some(chest));
        horizon_client::mobs::gear::set_trim(
            &mut m,
            horizon_client::mobs::gear::CHEST,
            Some(("minecraft:gold".into(), "minecraft:coast".into())),
        );
        let gold = "minecraft:trims/color_palettes/gold";
        assert_eq!(
            textures(&m, &assets),
            [
                "entity/equipment/humanoid/iron".to_owned(),
                format!("horizon/trim/minecraft:trims/entity/humanoid/coast/{gold}"),
            ]
        );
    }
    /// `HumanoidArmorLayer.renderArmorPiece`: a baby wears the `humanoid_baby`
    /// layers for every slot (leggings included), an adult the leggings' layers
    /// for its legs (#7302).
    #[test]
    fn a_babys_armour_wears_the_humanoid_baby_equipment_layers() {
        use horizon_items::equipment::{FEET, HEAD, LEGS};
        let assets = assets();
        let mut m = husk();
        m.extra.age = -24000;
        m.extra.equipment.set(
            HEAD,
            Some(worn(
                "minecraft:iron_helmet",
                "head",
                Some("minecraft:iron"),
            )),
        );
        m.extra.equipment.set(
            LEGS,
            Some(worn(
                "minecraft:iron_leggings",
                "legs",
                Some("minecraft:iron"),
            )),
        );
        m.extra.equipment.set(
            FEET,
            Some(worn(
                "minecraft:leather_boots",
                "feet",
                Some("minecraft:leather"),
            )),
        );
        assert_eq!(
            textures(&m, &assets),
            [
                "entity/equipment/humanoid_baby/iron",
                "entity/equipment/humanoid_baby/iron",
                "entity/equipment/humanoid_baby/leather",
                "entity/equipment/humanoid_baby/leather_overlay",
            ]
        );
        // The leather layer takes the colour it has when undyed, its overlay none.
        let items = Items::for_tests(Default::default());
        let worn = worn_equipment_layers(&m, &items, &assets);
        let layers = horizon_client::mobs::render::layers(&m, 0.0, &worn);
        assert_eq!(layers[2].color, 0xFF40_65A0);
        assert_eq!(layers[3].color, 0xFFFF_FFFF);
        assert_eq!(&*layers[1].model, "husk_baby#leggings");
        m.extra.age = 0;
        assert_eq!(
            textures(&m, &assets)[1],
            "entity/equipment/humanoid_leggings/iron"
        );
    }
}

#[cfg(test)]
#[path = "armor_stands/mount_body_armor_tests.rs"]
mod mount_body_armor_tests;

#[cfg(test)]
mod pumpkin_equippable_use_tests {
    use super::*;
    use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use horizon_core::position::ChunkPos;
    use horizon_protocol::packets::{
        configuration::ClientInformation,
        play::{Serverbound, UseItem},
    };
    use std::sync::{atomic::AtomicI32, mpsc};

    #[test]
    #[ignore = "daily"]
    fn h207_connected_use_item_adopts_actual_pumpkin_equippable_and_preserves_controls() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.world.loaded(8, 8));
            game.lan_host(
                crate::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "pumpkin-use-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    dimension: "minecraft:overworld".into(),
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let (tx, _rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 2,
                    uuid: 207,
                    name: "PumpkinGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [8.5, 200.0, 8.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            guest.selected = 0;
            guest.permission = 2;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            let clock = game.world.game_time;
            let eq = "minecraft:equippable={slot:\"head\"}";
            let marker = "minecraft:custom_data={h207:207}";
            let helmet = "minecraft:diamond_helmet[minecraft:custom_data={old:1}]";
            let mut failures = Vec::new();
            for (i, (label, mode, component, count, old, changed)) in [
            ("empty", "survival", Some(eq), 3, None, true),
            ("swap", "survival", Some(eq), 1, Some(helmet), true),
            ("creative", "creative", Some(eq), 3, None, true),
            ("prototype", "survival", None, 3, None, false),
            ("false", "survival", Some("minecraft:equippable={slot:\"head\",swappable:0b}"), 3, None, false),
            ("binding", "survival", Some(eq), 3, Some("minecraft:diamond_helmet[minecraft:enchantments={\"minecraft:binding_curse\":1},minecraft:custom_data={old:1}]"), false),
            ("same", "survival", Some(eq), 3, Some("minecraft:carved_pumpkin[minecraft:equippable={slot:\"head\"},minecraft:custom_data={h207:207}]"), false),
        ].into_iter().enumerate() {
            let held = format!("minecraft:carved_pumpkin[{}{}{}]", component.unwrap_or(""), if component.is_some() { "," } else { "" }, marker);
            let before = game.as_guest(2, |g| {
                assert_eq!(g.ui.registries.permission, 2);
                assert!(g.run_command("clear @s") || g.inventory.iter().all(Option::is_none));
                g.run_command("item replace entity @s armor.head with air");
                g.run_command(&format!("gamemode {mode}"));
                assert!(g.run_command(&format!("item replace entity @s weapon.mainhand with {held} {count}")));
                if let Some(old) = old { assert!(g.run_command(&format!("item replace entity @s armor.head with {old}"))); }
                assert_eq!(g.player.as_ref().unwrap().position, Vec3::new(8.5, 200.0, 8.5));
                let hand = g.held().unwrap().clone();
                assert_eq!(hand.item.as_ref(), "minecraft:carved_pumpkin");
                assert_eq!(hand.count, count);
                assert!(hand.data().unwrap().other("minecraft:custom_data").is_some());
                let actual = hand.data().unwrap().other("minecraft:equippable");
                assert_eq!(actual.is_some(), component.is_some());
                if let Some(actual) = actual {
                    assert_eq!(actual.get("slot"), Some(&horizon_core::nbt::Tag::String("head".into())));
                    assert_eq!(actual.get("swappable").and_then(horizon_client::item_data::component_bool), if label == "false" { Some(false) } else { None });
                }
                if label == "binding" { assert_eq!(g.armor[0].as_ref().unwrap().enchantment_level("minecraft:binding_curse"), 1); }
                if label == "same" { assert!(g.armor[0].as_ref().unwrap().same_item_same_components(&hand)); }
                (g.inventory.clone(), g.armor.clone(), hand)
            }).unwrap();
            let sequence = 207 + i as i32;
            game.lan_guest_packet(2, Serverbound::UseItem(UseItem { hand: 0, yaw: 0.0, pitch: 0.0, sequence }));
            assert!(game.lan.as_ref().unwrap().hub.guest(2).unwrap().ack_up_to.get() >= sequence);
            game.as_guest(2, |g| {
                let mut expected_inventory = before.0.clone();
                let mut expected_armor = before.1.clone();
                if changed {
                    let mut worn = before.2.clone();
                    worn.count = 1;
                    expected_armor[0] = Some(worn);
                    if label == "swap" { expected_inventory[0] = before.1[0].clone(); }
                    else if label == "empty" { expected_inventory[0].as_mut().unwrap().count = 2; }
                }
                if g.inventory != expected_inventory || g.armor != expected_armor {
                    failures.push((label, g.inventory.clone(), g.armor.clone()));
                }
                assert_eq!(g.world.game_time, clock);
            }).unwrap();
        }
            assert!(
                failures.is_empty(),
                "actual connected UseItem Equippable adoption failures: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
fn loaded_stand_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> crate::game::Game<'a> {
    use horizon_client::motion::PlayerMotion;

    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(14.5, 200.0, 14.5)).unwrap());
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    game
}

#[cfg(test)]
mod stand_water_fall_tests {
    use horizon_core::geometry::Vec3;

    /// `Entity.checkFallDamage`: an entity not yet in water looks again after its move
    /// (`updateInWaterStateAndDoWaterCurrentPushing`), so the tick a falling stand enters
    /// water its fall is reset, not added to (vanilla 26.3: a stand dropped 10 blocks into a
    /// water source reads `fall_distance` 0.0 on the tick it enters it).
    #[test]
    #[ignore = "daily"]
    fn a_falling_stand_entering_water_has_its_fall_reset_that_tick() {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        assert!(game.run_command("fill 0 189 0 15 189 15 stone"));
        assert!(game.run_command("setblock 4 190 4 water"));
        assert!(game.run_command(
            "summon armor_stand 4.5 200.0 4.5 {UUID:[I;42322,0,0,1],Motion:[0.0d,0.0d,0.0d]}"
        ));
        let mut entered = None;
        for t in 1..=40 {
            game.tick_armor_stands().unwrap();
            let a = &game.armor_stands[0];
            // A source's surface is 8/9 up its block: below that the stand is in it.
            if a.position.y < 190.88 {
                entered = Some((t, a.position.y, a.enchantment_fall_distance));
                break;
            }
            assert!(a.enchantment_fall_distance >= 0.0);
        }
        let (t, y, fall) = entered.expect("the stand reaches the water");
        assert_eq!(
            fall, 0.0,
            "tick {t}: in the water at y {y}, the fall is reset"
        );
    }

    /// A game with a stone floor at y 189 around (4, 190, 4), commands on.
    fn floored_game<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> crate::game::Game<'a> {
        let mut game = super::loaded_stand_game(resources);
        assert!(game.run_command("fill 0 189 0 15 189 15 stone"));
        game
    }

    /// The current an entity at the stand's place and box gets from still rest
    /// (`update_entity_fluids` with no speed of its own).
    fn current_at(game: &crate::game::Game<'_>) -> Vec3 {
        let a = &game.armor_stands[0];
        let mut current = Vec3::ZERO;
        horizon_client::entities::update_entity_fluids(
            a.bounds(),
            a.position,
            a.fluid_eye_y(),
            &mut current,
            &game.world,
            &game.res.motion().fluids,
            &game.loop_context,
        );
        current
    }

    /// `Entity.move` -> `checkFallDamage`: the current the stand meets as its move takes it
    /// into water is added before the travel's air drag (`0.91`), as a mob's is, so a stand
    /// dropping into water flowing east keeps the current times 0.91 that tick, not all of it.
    #[test]
    #[ignore = "daily"]
    fn a_stand_dropping_into_flowing_water_has_that_current_dragged() {
        let mut resources = None;
        let mut game = floored_game(&mut resources);
        // A source at x 3 runs east down a stone channel at z 4.
        assert!(game.run_command("fill 2 190 3 7 190 3 stone"));
        assert!(game.run_command("fill 2 190 5 7 190 5 stone"));
        assert!(game.run_command("setblock 3 190 4 water"));
        assert!(game.run_command("setblock 4 190 4 water[level=1]"));
        assert!(game.run_command("setblock 5 190 4 water[level=2]"));
        assert!(game.run_command(
            "summon armor_stand 4.5 196.0 4.5 {UUID:[I;42323,0,0,1],Motion:[0.0d,0.0d,0.0d]}"
        ));
        for t in 1..=40 {
            let x = game.armor_stands[0].velocity.x;
            game.tick_armor_stands().unwrap();
            let a = &game.armor_stands[0];
            let current = current_at(&game);
            if current.x != 0.0 {
                assert_eq!(x, 0.0, "tick {t}: no current before the water");
                let dragged = current.x * f64::from(0.91f32);
                assert!(
                    (a.velocity.x - dragged).abs() < 1.0e-9,
                    "tick {t}: x speed {} after entering, the current {} dragged is {dragged}",
                    a.velocity.x,
                    current.x
                );
                return;
            }
        }
        panic!("the stand never reached the current");
    }

    /// A NoGravity stand does not travel, so its move never looks at the fluids again: in
    /// flowing lava it gets the tick's one current push (`baseTick`), not two.
    #[test]
    #[ignore = "daily"]
    fn a_no_gravity_stand_in_flowing_lava_is_pushed_once_a_tick() {
        let mut resources = None;
        let mut game = floored_game(&mut resources);
        assert!(game.run_command("fill 2 190 3 7 190 3 stone"));
        assert!(game.run_command("fill 2 190 5 7 190 5 stone"));
        assert!(game.run_command("setblock 3 190 4 lava"));
        assert!(game.run_command("setblock 4 190 4 lava[level=2]"));
        assert!(game.run_command("setblock 5 190 4 lava[level=4]"));
        assert!(game.run_command(
            "summon armor_stand 4.5 190.0 4.5 {UUID:[I;42324,0,0,1],NoGravity:1b,Motion:[0.0d,0.0d,0.0d]}"
        ));
        let current = current_at(&game);
        assert!(current.x > 0.0, "the lava runs east");
        game.tick_armor_stands().unwrap();
        let x = game.armor_stands[0].velocity.x;
        assert!(
            (x - current.x).abs() < 1.0e-12,
            "one push: x speed {x}, the current {}",
            current.x
        );
    }
}

#[cfg(test)]
mod stand_stuck_tests {
    use horizon_core::geometry::Vec3;

    /// One particle-engine tick: queued spawns go live (`particlesToAdd`).
    fn tick_particles(game: &mut crate::game::Game<'_>) {
        let level = horizon_client::particles::ParticleLevel {
            world: &game.world,
            facts: game.res.facts(),
            collision: game.collision,
            player: None,
            cached_chunk: std::cell::Cell::new(None),
        };
        game.particles.tick(&level);
    }

    /// A game with a stone floor at y 189, commands on, and a stand summoned at `y` over
    /// (4.5, 4.5) after `setup`.
    fn stand_game<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        setup: &str,
        y: f64,
    ) -> crate::game::Game<'a> {
        let mut game = super::loaded_stand_game(resources);
        assert!(game.run_command("fill 0 189 0 15 189 15 stone"));
        assert!(game.run_command(setup));
        assert!(game.run_command(&format!(
            "summon armor_stand 4.5 {y} 4.5 {{UUID:[I;42325,0,0,1],Motion:[0.0d,0.0d,0.0d]}}"
        )));
        game
    }

    /// `PowderSnowBlock.entityInside` -> `makeStuckInBlock` for a living entity whose feet are
    /// in powder snow: the fall so far is forgotten, and the next move goes 1.5 times the
    /// speed and stops it. Since 26.4 the fall update runs after the inside effects, so the
    /// entry tick's own sink (0.37663049823865435 from y=192) is what remains recorded.
    #[test]
    #[ignore = "daily"]
    fn a_stand_in_powder_snow_is_stuck_and_forgets_its_fall() {
        let mut resources = None;
        let mut game = stand_game(&mut resources, "setblock 4 190 4 powder_snow", 192.0);
        let mut inside = false;
        for t in 1..=40 {
            let (y, speed) = {
                let a = &game.armor_stands[0];
                (a.position.y, a.velocity.y)
            };
            game.tick_armor_stands().unwrap();
            let a = &game.armor_stands[0];
            if inside {
                assert!(
                    (a.position.y - (y + speed * 1.5)).abs() < 1.0e-9,
                    "tick {t}: stuck, it moves 1.5 times {speed}: from {y} to {}",
                    a.position.y
                );
                assert_eq!(a.velocity.y, -0.08 * f64::from(0.98f32), "tick {t}");
                return;
            }
            if a.position.y < 191.0 {
                assert!(
                    (a.enchantment_fall_distance - 0.37663049823865435).abs() < 1.0e-12,
                    "tick {t}: in the snow, fall {}",
                    a.enchantment_fall_distance
                );
                inside = true;
            }
        }
        panic!("the stand never reached the snow");
    }

    /// `PowderSnowBlock.entityInside` for a stand: a burning stand melts the
    /// snow it is in even outside the world border, because vanilla's
    /// `Entity.mayInteract` is unconditional and `ServerLevel` restricts only
    /// players (`ServerPlayer.mayInteract`).
    #[test]
    #[ignore = "daily"]
    fn a_burning_stand_melts_powder_snow_outside_the_border() {
        let mut resources = None;
        let mut game = stand_game(&mut resources, "setblock 4 190 4 powder_snow", 190.0);
        game.border.set_center([1000.0, 1000.0]);
        game.border.set_size(100.0);
        game.armor_stands[0].fire_ticks = 100;
        game.tick_armor_stands().unwrap();
        let state = game.world.block(4, 190, 4);
        assert_eq!(
            &*game.res.facts().get(state).name,
            "minecraft:air",
            "the burning stand melts the snow outside the border"
        );
        assert!(
            game.armor_stands[0].fire_ticks <= 0,
            "the snow puts the stand out"
        );
    }

    /// `PowderSnowBlock.entityInside`'s snowflake for a stand: the gate is
    /// `getKnownMovement`, the move this tick made, not the velocity the
    /// stuck move zeroes, so a stand travelling sideways through powder snow
    /// throws snowflakes tick after tick.
    #[test]
    #[ignore = "daily"]
    fn a_stand_moving_through_powder_snow_throws_snowflakes() {
        let mut resources = None;
        let mut game = stand_game(&mut resources, "fill 0 190 0 15 196 15 powder_snow", 193.0);
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        // `ClientLevel.addParticle` drops flakes past 32 blocks of the camera.
        game.particles.camera = [4.5, 193.0, 4.5];
        // Spawned particles queue in the engine until its next tick.
        tick_particles(&mut game);
        // One tick to establish the stuck state before the baseline: a new
        // stand starts unstuck, so its first move keeps its horizontal
        // velocity and a velocity-gated snowflake could satisfy the count
        // below even if every stuck tick emitted nothing.
        game.armor_stands[0].velocity.x = 0.3;
        game.tick_armor_stands().unwrap();
        tick_particles(&mut game);
        let before = game.particles.len();
        for _ in 0..40 {
            game.armor_stands[0].velocity.x = 0.3;
            game.tick_armor_stands().unwrap();
        }
        tick_particles(&mut game);
        assert!(
            game.particles.len() > before,
            "a sideways stand in powder snow throws snowflakes: {} -> {}",
            before,
            game.particles.len()
        );
    }

    /// `Entity.applyEffectsFromBlocks` sweeps the whole move: a stand falling 4 blocks in one
    /// tick straight through a single cobweb is stuck by it and forgets its fall so far;
    /// since 26.4 the fall update then adds this tick's movement, recording the full 4.
    #[test]
    #[ignore = "daily"]
    fn a_stand_falling_fast_through_a_cobweb_is_stuck_by_it() {
        let mut resources = None;
        let mut game = stand_game(&mut resources, "setblock 4 195 4 cobweb", 197.0);
        game.armor_stands[0].velocity = Vec3::new(0.0, -4.0, 0.0);
        game.tick_armor_stands().unwrap();
        let a = &game.armor_stands[0];
        assert!(
            a.position.y + 1.975 < 195.0,
            "the move passed the web: y {}",
            a.position.y
        );
        assert_eq!(
            a.enchantment_fall_distance, 4.0,
            "the web forgot the fall so far"
        );
        assert!(a.stuck.length_squared() > 0.0, "the web left it stuck");
    }

    /// `WebBlock.entityInside` -> `makeStuckInBlock`: a stand in a cobweb moves 0.25 of its
    /// speed across and 0.05 of it down, and stops.
    #[test]
    #[ignore = "daily"]
    fn a_stand_in_a_cobweb_is_stuck() {
        let mut resources = None;
        let mut game = stand_game(&mut resources, "setblock 4 191 4 cobweb", 191.5);
        game.tick_armor_stands().unwrap();
        let (y, speed) = {
            let a = &game.armor_stands[0];
            (a.position.y, a.velocity.y)
        };
        assert!(speed < 0.0, "gravity pulls it");
        game.tick_armor_stands().unwrap();
        let a = &game.armor_stands[0];
        assert!(
            (a.position.y - (y + speed * f64::from(0.05f32))).abs() < 1.0e-9,
            "stuck in the web: from {y} by {speed} to {}",
            a.position.y
        );
    }
}

#[cfg(test)]
mod stand_lodestone_inventory_tick_tests {
    use horizon_client::motion::PlayerMotion;
    use horizon_core::{geometry::Vec3, position::BlockPos};

    #[test]
    #[ignore = "daily"]
    fn actual_stand_equipment_compasses_tick_after_loaded_lodestone_removal() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.level.health = 20.0;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(14.5, 200.0, 14.5)).unwrap());
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command("setblock 12 200 12 lodestone"));
        assert!(game.world.loaded(12, 12));
        let mut ids = Vec::new();
        for (n, dim, tracked, target) in [
            (1, "minecraft:overworld", true, true),
            (2, "minecraft:overworld", false, true),
            (3, "minecraft:the_nether", true, true),
            (4, "minecraft:overworld", true, false),
        ] {
            let who = format!("0000a551-0000-0000-0000-{n:012x}");
            let x = f64::from(n * 2) + 0.5;
            assert!(game.run_command(&format!("summon armor_stand {x} 200.0 4.5 {{UUID:[I;42321,0,0,{n}],Health:20f,NoGravity:1b}}")));
            let id = game
                .armor_stands
                .iter()
                .find(|a| game.persist.uuid_of(a.id) == Some([42321, 0, 0, n]))
                .unwrap()
                .id;
            let tracker = format!(
                "{}tracked:{tracked}",
                if target {
                    format!("target:{{dimension:\"{dim}\",pos:[I;12,200,12]}},")
                } else {
                    String::new()
                }
            );
            for hand in ["mainhand", "offhand"] {
                assert!(game.run_command(&format!("item replace entity {who} weapon.{hand} with compass[minecraft:lodestone_tracker={{{tracker}}},minecraft:custom_data={{marker:{n}}}] 1")));
            }
            let a = game.armor_stands.iter().find(|a| a.id == id).unwrap();
            assert_eq!(a.position, Vec3::new(x, 200.0, 4.5));
            assert!(a.no_gravity);
            assert!(a.first_tick, "fresh actual stand has not ticked yet");
            assert_eq!(a.health, 20.0);
            for stack in a.equipment.iter().take(2).flatten() {
                assert_eq!(&*stack.item, "minecraft:compass");
                assert_eq!(stack.count, 1);
                assert_eq!(
                    stack
                        .data()
                        .unwrap()
                        .other("minecraft:lodestone_tracker")
                        .unwrap()
                        .get("target")
                        .is_some(),
                    target
                );
            }
            assert!(game.persist.raw.remove(&id).is_some());
            ids.push((id, n, target));
        }
        for hand in ["mainhand", "offhand"] {
            assert!(game.run_command(&format!("item replace entity @s weapon.{hand} with compass[minecraft:lodestone_tracker={{target:{{dimension:\"minecraft:overworld\",pos:[I;12,200,12]}},tracked:true}}] 1")));
        }
        assert!(game.run_command("setblock 12 200 12 air"));
        assert_eq!(
            &*game.res.facts().get(game.world.block(12, 200, 12)).name,
            "minecraft:air"
        );
        game.world.game_time += 1;
        game.tick_lodestone_compasses();
        for slot in [0, crate::game::shield::OFFHAND_SLOT] {
            assert!(
                game.stack_in(slot)
                    .unwrap()
                    .data()
                    .unwrap()
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_none(),
                "actual player tick positive control"
            );
        }
        assert!(
            game.entity_ticking_area()(2, 4),
            "actual entity-ticking chunk admission"
        );
        game.tick_armor_stands().unwrap();
        let mut mismatches = Vec::new();
        for (id, n, target) in ids {
            let a = game.armor_stands.iter().find(|a| a.id == id).unwrap();
            assert_eq!(a.position, Vec3::new(f64::from(n * 2) + 0.5, 200.0, 4.5));
            assert_eq!(a.health, 20.0);
            assert!(a.no_gravity);
            for (slot, stack) in a.equipment.iter().take(2).enumerate() {
                let stack = stack.as_ref().unwrap();
                assert_eq!(stack.count, 1);
                let data = stack.data().unwrap();
                assert_eq!(
                    data.other("minecraft:custom_data").unwrap().get("marker"),
                    Some(&horizon_core::nbt::Tag::Int(n))
                );
                let present = data
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some();
                if present != (target && n != 1) {
                    mismatches.push((n, slot, present));
                }
            }
            let saved = horizon_client::entity_nbt::armor_stand_to_nbt(a, [42321, 0, 0, n], None);
            assert!(
                saved.get("equipment").is_some(),
                "actual no-raw model writer"
            );
            for slot in 0..2 {
                let key = horizon_client::entities::ArmorStand::SLOTS[slot];
                let saved_target = saved
                    .get("equipment")
                    .unwrap()
                    .get(key)
                    .unwrap()
                    .get("components")
                    .unwrap()
                    .get("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some();
                let modeled_target = a.equipment[slot]
                    .as_ref()
                    .unwrap()
                    .data()
                    .unwrap()
                    .other("minecraft:lodestone_tracker")
                    .unwrap()
                    .get("target")
                    .is_some();
                assert_eq!(
                    saved_target, modeled_target,
                    "no-raw writer preserves actual tracker state"
                );
            }
        }
        assert!(
            mismatches.is_empty(),
            "actual stand equipment inventory tick mismatches: {mismatches:?}"
        );
    }
}

#[cfg(test)]
mod postbaseline_lodestone_controls {
    //! Added after baseline: source-backed slots and preservation, not new runtime breadth.
    use super::Game;
    use horizon_client::{chunk::Chunk, entities::ArmorStand, items::ItemStack};
    use horizon_core::position::BlockPos;
    use std::sync::Arc;

    fn stack<'g>(game: &'g Game<'_>, id: u32, slot: usize) -> &'g ItemStack {
        game.armor_stands
            .iter()
            .find(|a| a.id == id)
            .unwrap()
            .equipment[slot]
            .as_ref()
            .unwrap()
    }
    fn has_target(stack: &ItemStack) -> bool {
        stack
            .data()
            .unwrap()
            .other("minecraft:lodestone_tracker")
            .unwrap()
            .get("target")
            .is_some()
    }
    fn item(id: &str, tracker: &str, marker: usize, count: usize) -> String {
        format!(
            "{{id:\"{id}\",count:{count},components:{{\"minecraft:lodestone_tracker\":{{{tracker}}},\"minecraft:custom_data\":{{marker:{marker}}}}}}}"
        )
    }

    #[test]
    #[ignore = "daily"]
    fn postbaseline_six_slots_noncompass_guard_and_dimension_preservation() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command("setblock 12 200 12 lodestone"));
        let tracked = "target:{dimension:\"minecraft:overworld\",pos:[I;12,200,12]},tracked:true";
        let slots = ArmorStand::SLOTS
            .iter()
            .enumerate()
            .map(|(slot, key)| format!("{key}:{}", item("minecraft:compass", tracked, slot, 1)))
            .collect::<Vec<_>>()
            .join(",");
        assert!(game.run_command(&format!("summon armor_stand 4.5 200.0 4.5 {{UUID:[I;42321,0,0,100],Health:20f,NoGravity:1b,equipment:{{{slots}}}}}")));
        let mixed = format!(
            "mainhand:{},offhand:{},head:{},feet:{}",
            item("minecraft:stone", tracked, 66, 3),
            item(
                "minecraft:compass",
                "target:{dimension:\"minecraft:the_nether\",pos:[I;12,200,12]},tracked:true",
                77,
                1
            ),
            item(
                "minecraft:compass",
                "target:{dimension:\"minecraft:overworld\",pos:[I;12,200,12]},tracked:false",
                88,
                1
            ),
            item("minecraft:compass", "tracked:true", 99, 1)
        );
        assert!(game.run_command(&format!("summon armor_stand 8.5 200.0 8.5 {{UUID:[I;42321,0,0,101],Health:20f,NoGravity:1b,equipment:{{{mixed}}}}}")));
        game.world
            .chunks
            .insert((4, 4), Arc::new(Chunk::empty(4, 4)));
        game.block_ticks
            .add_empty_chunk(BlockPos::new(64, 0, 64).chunk())
            .unwrap();
        game.load_ticking_neighbourhood(0, 0);
        assert!(game.run_command("fill 64 199 64 79 199 79 stone"));
        assert!(game.run_command(&format!("summon armor_stand 65.5 200.0 65.5 {{UUID:[I;42321,0,0,102],Health:20f,NoGravity:1b,equipment:{{mainhand:{}}}}}",item("minecraft:compass",tracked,100,1))));
        let id = |n| {
            game.armor_stands
                .iter()
                .find(|a| game.persist.uuid_of(a.id) == Some([42321, 0, 0, n]))
                .unwrap()
                .id
        };
        let (all, mixed, inactive) = (id(100), id(101), id(102));
        // Direct class ticks do not refresh the headless fixture's tickets.
        // Use the existing ticket model: only chunk zero is forced to tick.
        game.tickets.update(Some(crate::ticket_levels::Sources {
            forced: vec![(0, 0)],
            ..Default::default()
        }));
        assert!(game.entity_ticking_area()(4, 4));
        assert!(!game.entity_ticking_area()(65, 65));
        assert!(game.world.loaded(65, 65));
        let before: Vec<_> = (0..6)
            .map(|slot| {
                game.armor_stands
                    .iter()
                    .find(|a| a.id == mixed)
                    .unwrap()
                    .equipment[slot]
                    .as_ref()
                    .map(horizon_items::item_nbt::item_to_nbt)
            })
            .collect();
        assert!(has_target(stack(&game, mixed, 0)));
        assert!(has_target(stack(&game, mixed, 1)));
        assert!(has_target(stack(&game, mixed, 5)));
        assert!(!has_target(stack(&game, mixed, 2)));
        assert!(has_target(stack(&game, inactive, 0)));
        for slot in 0..6 {
            assert!(has_target(stack(&game, all, slot)));
        }
        let dimension = game.dim;
        let chunks: std::collections::HashSet<_> = game.world.chunks.keys().copied().collect();
        assert!(game.run_command("setblock 12 200 12 air"));
        game.world.game_time += 1;
        game.tick_armor_stands().unwrap();
        assert!(
            !game
                .armor_stands
                .iter()
                .find(|a| a.id == all)
                .unwrap()
                .first_tick,
            "active stand really ticked"
        );
        assert!(
            game.armor_stands
                .iter()
                .find(|a| a.id == inactive)
                .unwrap()
                .first_tick,
            "non-ticking guard unchanged"
        );
        for slot in 0..6 {
            let s = stack(&game, all, slot);
            assert!(!has_target(s), "source-backed equipment slot {slot}");
            assert_eq!(s.count, 1);
            assert_eq!(
                s.data()
                    .unwrap()
                    .other("minecraft:custom_data")
                    .unwrap()
                    .get("marker"),
                Some(&horizon_core::nbt::Tag::Int(slot as i32))
            );
        }
        let after: Vec<_> = (0..6)
            .map(|slot| {
                game.armor_stands
                    .iter()
                    .find(|a| a.id == mixed)
                    .unwrap()
                    .equipment[slot]
                    .as_ref()
                    .map(horizon_items::item_nbt::item_to_nbt)
            })
            .collect();
        assert_eq!(
            before, after,
            "actual non-compass/untracked/other-dimension/targetless stacks preserved"
        );
        assert!(has_target(stack(&game, inactive, 0)));
        assert_eq!(game.dim, dimension);
        assert_eq!(
            game.world
                .chunks
                .keys()
                .copied()
                .collect::<std::collections::HashSet<_>>(),
            chunks
        );
    }
}

#[cfg(test)]
mod stand_shulker_join_order_tests {
    /// A shulker hanging from a ceiling block opens its lid downward onto an
    /// armor stand falling toward the floor under it, the stand having joined
    /// the level after the shulker. The fall step (0.026) alone does not
    /// reach the floor 0.03 below the stand; the lid's first push (0.006)
    /// makes up the difference. Vanilla ticks the stand after the shulker,
    /// so the push lands first and the stand's own travel then lands it on
    /// the floor that same tick, grounded. Ticking the stand first instead
    /// leaves it short of the floor — and fallen out of the lid's swept box
    /// — so the push never reaches it that tick.
    #[test]
    #[ignore = "daily"]
    fn a_later_stand_stays_grounded_when_a_shulker_lid_push_is_stopped_by_the_floor() {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command("setblock 8 203 8 stone"));
        // The shulker joins first, hanging lid-down from the ceiling block.
        // The stand joins after it, falling toward the floor with its head
        // in the swept lid box (the shell's bottom face is at y 202, the
        // stand's top just above it).
        assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
        assert!(game.run_command(
            "summon minecraft:armor_stand 8.5 200.03 8.5 {Health:20f,Motion:[0.0d,-0.026d,0.0d]}"
        ));
        assert_eq!(game.armor_stands.len(), 1);
        // Open the lid: its first step down pushes the falling stand, whose
        // own tick then lands it on the floor.
        let shulker = game
            .mobs
            .iter()
            .position(|m| m.species() == horizon_client::mobs::Species::Shulker)
            .expect("the shulker");
        assert!(
            game.armor_stands[0].join > game.mobs[shulker].join,
            "the stand joined after the shulker"
        );
        game.mobs[shulker].extra.counter = 100;
        game.tick_world(true).unwrap();
        let a = &game.armor_stands[0];
        assert_eq!(a.position.y, 200.0, "landed on the floor top that tick");
        assert!(
            a.on_ground,
            "grounded at the end of the tick the lid pushed it: vel.y {}",
            a.velocity.y
        );
        assert!(
            a.velocity.y < 0.0,
            "gravity's speed after its travel: {}",
            a.velocity.y
        );
    }

    /// Regression: a stand summoned before its shulker ticks before it, even
    /// when an unrelated shulker joined earlier somewhere else in the world.
    /// A ceiling shulker opens downward onto a stand resting on the floor
    /// under it, the stand having joined before the shulker (and after an
    /// unrelated floor shulker across the chunk). Vanilla ticks the stand
    /// first: its travel ends, then the lid's push — stopped by the floor —
    /// is its last move, leaving it grounded with no vertical speed. Deferring
    /// the stand behind every mob instead (the world's first shulker is
    /// earlier still) would travel it after the push, ending with gravity's
    /// speed.
    #[test]
    #[ignore = "daily"]
    fn a_stand_joined_before_its_shulker_ticks_ahead_of_the_push_despite_an_earlier_shulker() {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command("setblock 8 203 8 stone"));
        // An unrelated shulker joins first, far from the stand to come.
        assert!(game.run_command("summon minecraft:shulker 2.5 200.0 2.5 {AttachFace:0b,NoAI:1b}"));
        // The stand joins next, resting on the floor under a ceiling block.
        assert!(game.run_command("summon minecraft:armor_stand 8.5 200.0 8.5 {Health:20f}"));
        // Its shulker joins last, hanging lid-down over it.
        assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
        assert_eq!(game.armor_stands.len(), 1);
        let stand_join = game.armor_stands[0].join;
        let paired = game
            .mobs
            .iter()
            .position(|m| {
                m.species() == horizon_client::mobs::Species::Shulker && m.extra.variant3 == 1
            })
            .expect("the paired ceiling shulker");
        assert!(
            game.mobs
                .iter()
                .filter(|m| m.species() == horizon_client::mobs::Species::Shulker)
                .all(|m| m.extra.variant3 == 1 || m.join < stand_join),
            "an unrelated shulker joined before the stand, its paired one after"
        );
        assert!(
            !game.late_armor_stand_joins().contains(&stand_join),
            "the stand ticks before the mobs, not behind the unrelated shulker"
        );
        // Open the lid: once its sweep reaches the stand's head, the push
        // down is stopped by the floor the stand rests on.
        game.mobs[paired].extra.counter = 100;
        for _ in 0..4 {
            game.tick_world(true).unwrap();
        }
        let a = &game.armor_stands[0];
        assert_eq!(a.position.y, 200.0, "still resting on the floor top");
        assert_eq!(a.position.x, 8.5);
        assert_eq!(a.position.z, 8.5);
        assert!(
            a.on_ground,
            "grounded by the floor-stopped push: vel.y {}",
            a.velocity.y
        );
        assert_eq!(
            a.velocity.y, 0.0,
            "the push was the stand's last move this tick, so no gravity followed it"
        );
    }

    /// Regression: a shulker riding a stand that ticks after the mobs (an
    /// earlier shulker beside it can reach it) sits on the stand's head the
    /// same tick, not where the stand stood when the mobs seated it. The
    /// stand rises under its rider's seat (1.975 up) in its late tick.
    #[test]
    #[ignore = "daily"]
    fn a_rider_sits_on_its_stand_the_same_tick_the_stand_ticks_after_an_earlier_shulker() {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command("setblock 6 200 8 stone"));
        // A west wall shulker joins first; its lid opens east, over where
        // the stand will stand.
        assert!(game.run_command("summon minecraft:shulker 7.5 200.0 8.5 {AttachFace:4b,NoAI:1b}"));
        assert!(game.run_command(
            "summon minecraft:armor_stand 8.5 200.0 8.5 {Health:20f,Motion:[0.0d,0.6d,0.0d]}"
        ));
        assert!(game.run_command(
            "summon minecraft:shulker 8.5 201.975 8.5 {NoAI:1b,PersistenceRequired:1b}"
        ));
        assert_eq!(game.armor_stands.len(), 1);
        assert_eq!(game.mobs.len(), 2);
        // Mount the later shulker on the stand (`/ride`'s startRiding, as
        // the passenger tests set it up; selectors need residency a bare
        // test game has not registered yet).
        let rider = game
            .mobs
            .iter()
            .position(|m| m.position.x == 8.5)
            .expect("the riding shulker");
        let stand_id = game.armor_stands[0].id;
        game.mobs[rider].extra.mount = Some(stand_id);
        assert!(
            game.late_armor_stand_joins()
                .contains(&game.armor_stands[0].join),
            "the earlier wall shulker reaches the stand, so it ticks after the mobs"
        );
        game.tick_world(true).unwrap();
        let stand = &game.armor_stands[0];
        assert!(
            stand.position.y > 200.3,
            "the stand rose this tick: y {}",
            stand.position.y
        );
        let rider = game
            .mobs
            .iter()
            .find(|m| m.extra.mount == Some(stand.id))
            .expect("the riding shulker");
        assert_eq!(rider.position.x, 8.5);
        assert_eq!(rider.position.z, 8.5);
        assert_eq!(
            rider.position.y,
            stand.position.y + f64::from(1.975_f32),
            "the rider sits on the stand's head after its late move, not a tick behind"
        );
    }

    /// Regression: re-seating a late stand's passengers must not re-run the
    /// boat seats. `seat_boat_mobs` turns a boat rider's head by the boat's
    /// rotation delta on every call, so a second full seating pass in the
    /// same tick would apply that delta twice to a rider whose boat turned.
    #[test]
    #[ignore = "daily"]
    fn reseating_a_moved_stand_leaves_a_turning_boats_rider_head_alone() {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        assert!(game.run_command("summon minecraft:oak_boat 2.5 200.0 2.5"));
        assert!(game.run_command("summon minecraft:cow 2.5 201.0 2.5"));
        assert!(game.run_command("summon minecraft:armor_stand 8.5 200.0 8.5"));
        assert_eq!(game.boats.len(), 1);
        let boat_id = game.boats[0].id;
        let stand_id = game.armor_stands[0].id;
        let cow = game
            .mobs
            .iter()
            .position(|m| m.species() == horizon_client::mobs::Species::Cow)
            .expect("the cow");
        game.mobs[cow].extra.mount = Some(boat_id);
        game.mobs[cow].head_yaw = 0.0;
        let boat_i = game.boats.locate(game.boats[0].join).expect("the boat");
        game.boats.update(boat_i, |b| b.delta_rotation = 7.0);
        // The tick's seating: the boat turned 7 degrees under its rider.
        game.position_riders();
        assert_eq!(game.mobs[cow].head_yaw, 7.0, "the delta applied once");
        // A stand elsewhere moved in the late pass: its passengers alone are
        // re-seated, so the boat rider's head is not turned again.
        game.position_stand_riders(&[stand_id]);
        assert_eq!(
            game.mobs[cow].head_yaw, 7.0,
            "the late stand's re-seat must not re-apply the boat's delta"
        );
    }

    /// Regression: a stand that joined after a shulker, starts just outside
    /// its lid reach, and slides into the reach on its own travel this tick
    /// ticks behind the shulker, as in vanilla's join order. There the
    /// shulker ticks first, seeing the stand outside its reach, so its
    /// opening lid pushes nothing that tick, and the stand travels after.
    /// Ticking the stand first instead would carry it under the shell
    /// before the shulker ticks, into the lid's first swept box, and the
    /// push would land that tick.
    ///
    /// The ceiling shulker is pre-opened to a peek of 0.45, so its next
    /// opening step (to 0.5) sweeps the slab its stand's head crosses: the
    /// shell's bottom face moves from y 201.578 to y 201.5, and the swept
    /// box is y 201.5..201.578, x/z 8..9. The stand's top (y 201.539) lies
    /// in that slab but below the pre-tick shell, so travelling east into
    /// the footprint is unblocked before the shulker ticks and blocked at
    /// the shell's west face (x 8) after it.
    #[test]
    #[ignore = "daily"]
    fn a_stand_sliding_into_a_shulkers_lid_reach_ticks_behind_it() {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        assert!(game.run_command("fill 0 198 0 15 198 15 stone"));
        assert!(game.run_command("setblock 8 203 8 stone"));
        // The shulker joins first, hanging lid-down from the ceiling block,
        // its lid already opening (a peek of 0.45 of its counter's 100).
        assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
        // The stand joins after it, west of the lid's footprint (its box
        // ends at x 7.85, the reach starts at x 8), its head in the slab
        // the lid's next step sweeps, sliding east at 0.6 a tick.
        assert!(game.run_command(
            "summon minecraft:armor_stand 7.6 199.564 8.5 {Health:20f,Motion:[0.6d,0.0d,0.0d]}"
        ));
        assert_eq!(game.armor_stands.len(), 1);
        let shulker = game
            .mobs
            .iter()
            .position(|m| m.species() == horizon_client::mobs::Species::Shulker)
            .expect("the shulker");
        let stand_join = game.armor_stands[0].join;
        assert!(
            game.armor_stands[0].join > game.mobs[shulker].join,
            "the stand joined after the shulker"
        );
        assert!(
            !horizon_client::mobs::shulker::lid_reach(&game.mobs[shulker])
                .intersects(game.armor_stands[0].bounds()),
            "the stand starts outside the lid's reach"
        );
        game.mobs[shulker].extra.counter = 100;
        game.mobs[shulker].anim.v[horizon_client::mobs::shulker::PEEK] = 0.45;
        assert!(
            game.late_armor_stand_joins().contains(&stand_join),
            "the stand's travel this tick carries it into the reach, so it ticks behind the shulker"
        );
        game.tick_world(true).unwrap();
        let a = &game.armor_stands[0];
        // No push landed before its travel: the stand slid east until the
        // opened shell's west face (x 8) stopped it, a quarter-width short,
        // still at its travel height. Ticked first and pushed after, it
        // would stand at x 8.2, shoved down to y 199.486.
        assert!(
            (a.position.x - 7.75).abs() < 1.0e-6,
            "stopped at the opened shell's west face: x {}",
            a.position.x
        );
        assert!(
            (a.position.y - 199.564).abs() < 1.0e-9,
            "no lid push moved it down: y {}",
            a.position.y
        );
        assert!(
            (a.velocity.y + 0.0784).abs() < 1.0e-6,
            "gravity settled after its travel, as after any late tick: vel.y {}",
            a.velocity.y
        );
    }

    /// Regression (#29308): a waiting stand joined before a TNT, which joined
    /// before a later arrow. Vanilla ticks them in that join order, so the
    /// projectile batch's drain must not tick the TNT ahead of the stand.
    #[test]
    #[ignore = "daily"]
    fn tnt_joining_between_a_waiting_stand_and_a_later_arrow_ticks_after_the_stand() {
        use mod_api::{EntityTickListenedEvent, EntityTickPreEvent, Flow, Hooks, ServerHost};
        use std::sync::{Arc, Mutex};

        struct TickOrder(Arc<Mutex<Vec<u32>>>);
        #[mod_api::__subscriptions]
        impl Hooks for TickOrder {
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.0.lock().unwrap().push(event.entity);
                Flow::Continue
            }
        }

        let ticked = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "waiting_stand_tick_order",
            Box::new(TickOrder(ticked.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            let mut resources = None;
            let mut game = super::loaded_stand_game(&mut resources);
            game.options.dedicated = Some(Vec::new());
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.run_command("setblock 8 203 8 stone"));
            // Join order: shulker, waiting stand A, TNT, waiting stand B, arrow.
            assert!(
                game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}")
            );
            assert!(game.run_command(
                "summon minecraft:armor_stand 8.25 200.03 8.5 {Health:20f,Motion:[0.0d,-0.026d,0.0d]}"
            ));
            assert!(game.run_command("summon minecraft:tnt 4.5 200.0 4.5 {fuse:80,NoGravity:1b}"));
            assert!(game.run_command(
                "summon minecraft:armor_stand 8.75 200.03 8.5 {Health:20f,Motion:[0.0d,-0.026d,0.0d]}"
            ));
            assert!(game.run_command(
                "summon minecraft:arrow 12.5 201.0 12.5 {NoGravity:1b,Motion:[0d,0d,0d]}"
            ));
            let shulker_join = game
                .mobs
                .iter()
                .find(|m| m.species() == horizon_client::mobs::Species::Shulker)
                .expect("the shulker")
                .join;
            let stand_a_join = game.armor_stands[0].join;
            let tnt_join = game.tnts[0].join;
            let stand_b_join = game.armor_stands[1].join;
            let arrow_join = game.creatures.projectiles[0].join;
            assert!(
                shulker_join < stand_a_join
                    && stand_a_join < tnt_join
                    && tnt_join < stand_b_join
                    && stand_b_join < arrow_join,
                "join order: shulker {shulker_join:?}, stand A {stand_a_join:?}, tnt {tnt_join:?}, stand B {stand_b_join:?}, arrow {arrow_join:?}"
            );
            let late = game.late_armor_stand_joins();
            assert!(
                late.contains(&stand_a_join) && late.contains(&stand_b_join),
                "the earlier shulker reaches both stands, so they wait for the mobs"
            );
            let (stand_a_id, tnt_id, stand_b_id, arrow_id) = (
                game.armor_stands[0].id,
                game.tnts[0].id,
                game.armor_stands[1].id,
                game.creatures.projectiles[0].id,
            );
            // The first tick has announced nothing yet; mark the summoned
            // entities announced so the TNT and arrow take the early passes
            // this test exercises.
            game.ordered
                .announce_through(horizon_client::join_seq::JoinSeq::MAX);
            game.tick_world(true).unwrap();
            let ticked = ticked.lock().unwrap();
            let stand_a_at = ticked
                .iter()
                .position(|&id| id == stand_a_id)
                .expect("the first waiting stand ticked");
            let tnt_at = ticked
                .iter()
                .position(|&id| id == tnt_id)
                .expect("the TNT ticked");
            let stand_b_at = ticked
                .iter()
                .position(|&id| id == stand_b_id)
                .expect("the second waiting stand ticked");
            let arrow_at = ticked
                .iter()
                .position(|&id| id == arrow_id)
                .expect("the later arrow ticked in the same tick");
            assert!(
                stand_a_at < tnt_at,
                "the first waiting stand ticks before the TNT that joined after it: {ticked:?}"
            );
            assert!(
                tnt_at < stand_b_at,
                "the TNT ticks before the second waiting stand that joined after it: {ticked:?}"
            );
            assert!(
                stand_b_at < arrow_at,
                "the second waiting stand ticks before the arrow that joined after it: {ticked:?}"
            );
        });
    }
}

#[cfg(test)]
#[path = "armor_stands/dismount_tests.rs"]
mod dismount_tests;

#[cfg(test)]
#[path = "armor_stands/riding_tests.rs"]
mod riding_tests;

#[cfg(test)]
#[path = "armor_stands/glow_tests.rs"]
mod glow_tests;

#[cfg(test)]
#[path = "armor_stands/worn_move_tests.rs"]
mod worn_move_tests;
