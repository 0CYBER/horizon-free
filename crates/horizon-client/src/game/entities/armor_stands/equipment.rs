// Armor stand and humanoid worn-equipment layers, trims, and hand equipping.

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
    pub player: HashMap<&'static str, Arc<Part>>,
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
                player.insert(slot, Arc::new(part));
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
                player.insert(name, Arc::new(part));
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
    pub(in crate::game) fn player_armor_layers(
        &self,
    ) -> Vec<(&Arc<Part>, [f32; 4], u32, u32, bool)> {
        self.stack_armor_layers(&self.armor)
    }
    /// First-person armor with the helmet slot omitted before resolving its textures.
    pub(in crate::game) fn player_armor_layers_without_helmet(
        &self,
    ) -> Vec<(&Arc<Part>, [f32; 4], u32, u32, bool)> {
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
    ) -> Vec<(&Arc<Part>, [f32; 4], u32, u32, bool)> {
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
    ) -> Vec<(&Arc<Part>, [f32; 4], u32, u32, bool)> {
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
    ) -> Vec<(&Arc<Part>, [f32; 4], u32, u32, bool)> {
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
