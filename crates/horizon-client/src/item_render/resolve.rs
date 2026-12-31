use super::*;

impl ItemRenderer {
    /// A special model renderer's answer `parts` for a model node of `base`, prepared to draw:
    /// `base` and each model part baked once when the answer is accepted, so a draw looks
    /// nothing up by name; nested stack parts are kept for draw-time resolution so their own
    /// resource pack models, tints, foil and animations stay live. A model part naming a model
    /// the packs don't have refuses them all, and the layer draws the missing model.
    pub fn prepare_parts(
        &self,
        base: &str,
        parts: &[horizon_assets::item_model::SpecialPart],
    ) -> PreparedParts {
        let model_part = |model: &str, tints, pose, item_transform| {
            let entry = self.bake_entry(model);
            PreparedPart {
                content: PreparedPartContent::Model {
                    geometry: entry.model,
                    extents: entry.extents,
                    tints,
                    own_quads: 0,
                },
                pose,
                item_transform,
            }
        };
        let unknown = parts.iter().find_map(|p| match &p.kind {
            SpecialPartKind::Model(model) if !self.library.resolves(model) => Some(model.as_str()),
            _ => None,
        });
        let parts = match unknown {
            Some(unknown) => {
                warn_unknown_part_once(unknown);
                vec![model_part(
                    MISSING_MODEL,
                    Vec::new(),
                    horizon_assets::math::Mat4::IDENTITY,
                    None,
                )]
            }
            None => parts
                .iter()
                .map(|p| match &p.kind {
                    SpecialPartKind::Model(model) => {
                        model_part(model, p.tints.clone(), p.pose, p.item_transform.clone())
                    }
                    SpecialPartKind::Quads(quads) => {
                        // Only the geometry is drawn: the rest of the model is `base`'s.
                        let geometry = BakedItemModel {
                            quads: quads.clone(),
                            uses_block_light: false,
                            particle: horizon_assets::model::Material {
                                sprite: horizon_assets::item_bake::MISSING_SPRITE.to_owned(),
                                force_translucent: false,
                            },
                            transforms: Default::default(),
                        };
                        PreparedPart {
                            content: PreparedPartContent::Model {
                                extents: Arc::new(corners(&geometry)),
                                geometry: Arc::new(geometry),
                                tints: p.tints.clone(),
                                own_quads: quads.len(),
                            },
                            pose: p.pose,
                            item_transform: p.item_transform.clone(),
                        }
                    }
                    SpecialPartKind::Stack { stack, display } => PreparedPart {
                        content: PreparedPartContent::Stack {
                            stack: stack.clone(),
                            display: *display,
                        },
                        pose: p.pose,
                        item_transform: p.item_transform.clone(),
                    },
                })
                .collect(),
        };
        let base = self.bake(base);
        PreparedParts(Arc::new(PreparedSpecial { base, parts }))
    }
    /// The layers of a prepared answer (`LayerContent::Parts`), one for each model part and the
    /// resolved layers of each nested stack part. Returns `false` if a nested stack part was
    /// refused (cycle, budget exceeded, or nested refusal); at root depth this replaces the
    /// answer with the missing model.
    pub(super) fn push_parts(
        &self,
        layers: &mut Vec<LayerRender>,
        current_stack: &StackView,
        ctx: &Context<'_>,
        env: &dyn ItemEnv,
        (foil, transform): (FoilType, horizon_assets::math::Mat4),
        prepared: &PreparedParts,
    ) -> bool {
        let Some(prepared) = prepared.0.downcast_ref::<PreparedSpecial>() else {
            // Only `prepare_parts` makes them.
            return true;
        };
        let base = &prepared.base;
        let layers_start = layers.len();
        let has_stack = prepared
            .parts
            .iter()
            .any(|p| matches!(p.content, PreparedPartContent::Stack { .. }));
        let _self_active = (has_stack && NESTED_STACKS.with(|s| s.active.borrow().is_empty()))
            .then(|| ActiveStackGuard::push(current_stack.clone(), ctx.display));
        let mut refused = false;
        for part in &prepared.parts {
            // Under `applyTransform`'s half-block offset, so a part's pose is about the model's
            // corner, as its elements are (and for a nested stack, places the inner item's centre).
            let local = transform.mul(&part.pose);
            let matrix = match part.item_transform.as_ref() {
                Some(item_transform) => horizon_assets::item_bake::item_transform_matrix(
                    Some(item_transform),
                    ctx.display.left_hand(),
                )
                .mul(&local),
                None => base.layer_matrix(ctx.display, &local),
            };
            match &part.content {
                PreparedPartContent::Model {
                    geometry,
                    extents,
                    tints,
                    own_quads,
                } => {
                    let own_quads = NESTED_STACKS.with(|s| {
                        s.own_quads.set(s.own_quads.get() + own_quads);
                        s.own_quads.get()
                    });
                    if own_quads > mod_api::MAX_SPECIAL_MODEL_QUADS {
                        warn_nested_stack_once(
                            &current_stack.item,
                            "too many renderers' quads in one draw",
                        );
                        refused = true;
                        break;
                    }
                    layers.push(LayerRender {
                        geometry: LayerGeometry::Quads(geometry.clone()),
                        tints: tints.clone(),
                        nested: false,
                        foil,
                        matrix: glam_matrix(&matrix),
                        uses_block_light: base.uses_block_light,
                        particle: sprite_name(&base.particle.sprite).to_owned(),
                        extents: extents.clone(),
                    });
                }
                PreparedPartContent::Stack {
                    stack: inner_stack,
                    display: inner_display,
                } => {
                    let is_cycle = NESTED_STACKS.with(|s| {
                        s.active.borrow().iter().any(|(stack, display)| {
                            display == inner_display && stack == inner_stack
                        })
                    });
                    if is_cycle {
                        warn_nested_stack_once(&current_stack.item, "cyclic nested item stack");
                        refused = true;
                        break;
                    }
                    let over_budget =
                        NESTED_STACKS.with(|s| s.expanded.get() >= mod_api::MAX_NESTED_STACK_PARTS);
                    if over_budget {
                        warn_nested_stack_once(
                            &current_stack.item,
                            "too many nested item stack parts",
                        );
                        refused = true;
                        break;
                    }
                    NESTED_STACKS.with(|s| s.expanded.set(s.expanded.get() + 1));
                    let _inner_active = ActiveStackGuard::push(inner_stack.clone(), *inner_display);
                    let (inner_state, ok) = self.resolve_inner(
                        inner_stack,
                        *inner_display,
                        ctx.owner,
                        ctx.level,
                        ctx.seed,
                        env,
                        None,
                        Vec::new(),
                    );
                    drop(_inner_active);
                    if !ok {
                        refused = true;
                        break;
                    }
                    let outer_glam = glam_matrix(&matrix);
                    for mut inner_layer in inner_state.layers {
                        inner_layer.matrix = outer_glam * inner_layer.matrix;
                        inner_layer.uses_block_light = base.uses_block_light;
                        inner_layer.nested = true;
                        sprite_name(&base.particle.sprite).clone_into(&mut inner_layer.particle);
                        layers.push(inner_layer);
                    }
                }
            }
        }
        if refused {
            layers.truncate(layers_start);
            if NESTED_STACKS.with(|s| s.depth.get()) == 1 {
                let entry = self.bake_entry(MISSING_MODEL);
                layers.push(LayerRender {
                    geometry: LayerGeometry::Quads(entry.model),
                    tints: Vec::new(),
                    nested: false,
                    foil,
                    matrix: glam_matrix(&base.layer_matrix(ctx.display, &transform)),
                    uses_block_light: base.uses_block_light,
                    particle: sprite_name(&base.particle.sprite).to_owned(),
                    extents: entry.extents,
                });
            }
            return false;
        }
        true
    }
    /// `ItemModelResolver.updateForTopItem`.
    pub fn resolve(
        &self,
        stack: &StackView,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        level: Option<&LevelState>,
        seed: i32,
        env: &dyn ItemEnv,
    ) -> ItemRenderState {
        self.resolve_with_rule(stack, display, owner, level, seed, env, None)
    }
    /// [`Self::resolve`] for a stack OptiFine CIT item rule `rule` (an index
    /// into `cit.rules.rules`) matched: its model layers draw what the rule
    /// swaps them for.
    pub fn resolve_with_rule(
        &self,
        stack: &StackView,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        level: Option<&LevelState>,
        seed: i32,
        env: &dyn ItemEnv,
        rule: Option<usize>,
    ) -> ItemRenderState {
        self.resolve_with_rule_into(stack, display, owner, level, seed, env, rule, Vec::new())
    }
    /// [`Self::resolve_with_rule`], reusing the buffer of `layers` (cleared before population).
    pub fn resolve_with_rule_into(
        &self,
        stack: &StackView,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        level: Option<&LevelState>,
        seed: i32,
        env: &dyn ItemEnv,
        rule: Option<usize>,
        layers: Vec<LayerRender>,
    ) -> ItemRenderState {
        self.resolve_inner(stack, display, owner, level, seed, env, rule, layers)
            .0
    }
    /// Return a key only for dynamic items that cannot use the existing static memo caches.
    pub(super) fn dynamic_cache_key(
        &self,
        stack: &StackView,
        resolved: &horizon_assets::item_model::ResolvedItem,
        display: DisplayContext,
        rule: Option<usize>,
    ) -> Option<DynamicStateKey> {
        if NESTED_STACKS.with(|s| s.depth.get()) != 1 {
            return None;
        }
        let static_model = match stack.patch.get("minecraft:item_model") {
            Some(Some(model)) => model
                .as_str()
                .and_then(|model| horizon_assets::item_model::identifier(model).ok())
                .is_some_and(|model| self.static_definitions.contains_key(&model)),
            Some(None) => false,
            None => {
                self.static_items.contains(&stack.item)
                    || self.static_component_items.contains_key(&stack.item)
            }
        };
        if static_model {
            None
        } else {
            dynamic_state_key(resolved, display, rule)
        }
    }

    pub(super) fn resolve_inner(
        &self,
        stack: &StackView,
        display: DisplayContext,
        owner: Option<&OwnerState>,
        level: Option<&LevelState>,
        seed: i32,
        env: &dyn ItemEnv,
        rule: Option<usize>,
        mut layers: Vec<LayerRender>,
    ) -> (ItemRenderState, bool) {
        let _depth = ResolveDepthGuard::enter();
        layers.clear();
        let ctx = Context {
            display,
            owner,
            level,
            seed,
        };
        let resolved = self.models.resolve(stack, &ctx, env);
        let cache_key = self.dynamic_cache_key(stack, &resolved, display, rule);
        if let Some(key) = cache_key.as_ref()
            && let Ok(cache) = self.dynamic_cache[display.index()].try_read()
            && let Some(state) = cache.get(key)
        {
            // Preserve the caller's allocation on a hit, just as the miss path does.
            layers.extend(state.layers.iter().cloned());
            return (
                ItemRenderState {
                    display: state.display,
                    layers,
                    oversized_in_gui: state.oversized_in_gui,
                    animated: state.animated,
                    cit_glint: state.cit_glint.clone(),
                    hdr_tier: state.hdr_tier,
                    hdr_light: state.hdr_light,
                },
                true,
            );
        }
        let mut animated = false;
        let mut ok = true;
        layers.reserve(resolved.layers.len());
        for layer in resolved.layers {
            let (geometry, baked, extents) = match layer.content {
                LayerContent::Model { model } => {
                    if let Some((baked, extents)) =
                        rule.and_then(|rule| self.cit_layer(rule, &model))
                    {
                        (LayerGeometry::Quads(baked.clone()), baked, extents)
                    } else {
                        let entry = self.bake_entry(&model);
                        (
                            LayerGeometry::Quads(entry.model.clone()),
                            entry.model,
                            entry.extents,
                        )
                    }
                }
                LayerContent::Sprite { sprite, mask } => {
                    let key = sprite_layer_key(&sprite, mask.as_deref());
                    let entry = self.baked_entry_with(&key, || {
                        bake_sprite_layer(&self.library, &self.sprites, &sprite, mask.as_deref())
                    });
                    (
                        LayerGeometry::Quads(entry.model.clone()),
                        entry.model,
                        entry.extents,
                    )
                }
                LayerContent::Refused if NESTED_STACKS.with(|s| s.depth.get()) > 1 => {
                    ok = false;
                    break;
                }
                LayerContent::Missing | LayerContent::Refused => {
                    let entry = self.bake_entry(MISSING_MODEL);
                    (
                        LayerGeometry::Quads(entry.model.clone()),
                        entry.model,
                        entry.extents,
                    )
                }
                LayerContent::Special {
                    base,
                    model,
                    argument,
                } => {
                    let entry = self.bake_entry(&base);
                    let extents = self.special_extents(&model);
                    (
                        LayerGeometry::Special { model, argument },
                        entry.model,
                        extents,
                    )
                }
                LayerContent::Parts(prepared) => {
                    // What a mod drew may change with every draw, so no GUI item is kept.
                    animated = true;
                    if !self.push_parts(
                        &mut layers,
                        stack,
                        &ctx,
                        env,
                        (layer.foil, layer.transform),
                        &prepared,
                    ) {
                        ok = false;
                        if NESTED_STACKS.with(|s| s.depth.get()) > 1 {
                            break;
                        }
                    }
                    continue;
                }
            };
            if layer.foil != FoilType::None {
                animated = true;
            }
            layers.push(LayerRender {
                geometry,
                tints: layer.tints,
                nested: false,
                foil: layer.foil,
                matrix: glam_matrix(&baked.layer_matrix(display, &layer.transform)),
                uses_block_light: baked.uses_block_light,
                particle: sprite_name(&baked.particle.sprite).to_owned(),
                extents,
            });
        }
        let state = ItemRenderState {
            display,
            layers,
            oversized_in_gui: resolved.oversized_in_gui,
            animated,
            cit_glint: None,
            hdr_tier: 0,
            hdr_light: 0,
        };
        if ok
            && let Some(key) = cache_key
            && let Ok(mut cache) = self.dynamic_cache[display.index()].try_write()
        {
            if !cache.contains_key(&key) && cache.len() >= self.cache_capacity {
                cache.clear();
            }
            cache.entry(key).or_insert_with(|| state.clone());
        }
        (state, ok)
    }
    /// `GrassColor.get` over the loaded colormap.
    pub fn grass_color(&self, temperature: f64, downfall: f64) -> i32 {
        let rain = downfall * temperature;
        let x = ((1.0 - temperature) * 255.0) as i64;
        let y = ((1.0 - rain) * 255.0) as i64;
        let index = (y << 8 | x) as usize;
        self.grass.get(index).copied().unwrap_or(-65281)
    }
    /// Submit a special model renderer directly (worn skulls of
    /// `CustomHeadLayer`, which draw the skull model, not the item).
    pub fn submit_special(
        &self,
        model: &SpecialModel,
        argument: &Value,
        has_foil: bool,
        pose: Mat4,
        sprites: &HashMap<String, Rect>,
        host: &dyn SpecialHost,
        sink: &mut dyn ItemSink,
    ) {
        special::submit(self, model, argument, has_foil, pose, sprites, host, sink);
    }
    /// `Item.getId` (0 when the registry report is missing).
    pub fn item_id(&self, item: &str) -> i32 {
        self.item_ids.get(item).copied().unwrap_or(0)
    }
    pub(crate) fn part(&self, key: &str) -> Option<&ModelPart> {
        self.parts.get(key)
    }
}

/// A special model renderer's answer as [`ItemRenderer::prepare_parts`] baked it.
struct PreparedSpecial {
    /// The model node's `base`: its display transforms, particle and GUI light.
    base: Arc<BakedItemModel>,
    parts: Vec<PreparedPart>,
}
enum PreparedPartContent {
    Model {
        geometry: Arc<BakedItemModel>,
        extents: Arc<Vec<Vec3>>,
        tints: Vec<i32>,
        /// How many of the quads the renderer made itself, not a model file.
        own_quads: usize,
    },
    Stack {
        stack: StackView,
        display: DisplayContext,
    },
}
struct PreparedPart {
    content: PreparedPartContent,
    pose: horizon_assets::math::Mat4,
    item_transform: Option<horizon_assets::model::ItemTransform>,
}
/// Per-thread nesting state for [`PreparedPartContent::Stack`] expansion during one top-level
/// [`ItemRenderer::resolve_with_rule_into`] call.
struct NestedStackState {
    depth: std::cell::Cell<usize>,
    expanded: std::cell::Cell<usize>,
    /// The quads renderers made themselves, over every nested stack.
    own_quads: std::cell::Cell<usize>,
    active: std::cell::RefCell<Vec<(StackView, DisplayContext)>>,
}
thread_local! {
    static NESTED_STACKS: NestedStackState = const {
        NestedStackState {
            depth: std::cell::Cell::new(0),
            expanded: std::cell::Cell::new(0),
            own_quads: std::cell::Cell::new(0),
            active: std::cell::RefCell::new(Vec::new()),
        }
    };
}
struct ResolveDepthGuard;
impl ResolveDepthGuard {
    pub(super) fn enter() -> Self {
        NESTED_STACKS.with(|s| s.depth.set(s.depth.get() + 1));
        Self
    }
}
impl Drop for ResolveDepthGuard {
    fn drop(&mut self) {
        NESTED_STACKS.with(|s| {
            let next = s.depth.get().saturating_sub(1);
            s.depth.set(next);
            if next == 0 {
                s.expanded.set(0);
                s.own_quads.set(0);
            }
        });
    }
}
struct ActiveStackGuard;
impl ActiveStackGuard {
    pub(super) fn push(stack: StackView, display: DisplayContext) -> Self {
        NESTED_STACKS.with(|s| s.active.borrow_mut().push((stack, display)));
        Self
    }
}
impl Drop for ActiveStackGuard {
    fn drop(&mut self) {
        NESTED_STACKS.with(|s| {
            s.active.borrow_mut().pop();
        });
    }
}
/// Says once per item id and reason that a nested stack part was refused.
fn warn_nested_stack_once(item: &str, reason: &'static str) {
    static SEEN: Mutex<std::collections::BTreeSet<(String, &'static str)>> =
        Mutex::new(std::collections::BTreeSet::new());
    if SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((item.to_owned(), reason))
    {
        log::warn!(
            "Horizon: a special model renderer for {item} was refused ({reason}); the item draws the missing model"
        );
    }
}
/// Says once per model id that a mod's special model renderer drew a model the packs don't have.
fn warn_unknown_part_once(model: &str) {
    static SEEN: Mutex<std::collections::BTreeSet<String>> =
        Mutex::new(std::collections::BTreeSet::new());
    if SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(model.to_owned())
    {
        log::warn!(
            "Horizon: a special model renderer drew the model {model}, which no pack has; the item draws the missing model"
        );
    }
}
/// A `horizon-assets` (row-major, JOML-exact) matrix as glam's.
pub fn glam_matrix(m: &horizon_assets::math::Mat4) -> Mat4 {
    Mat4::from_cols_array_2d(&m.rows()).transpose()
}
