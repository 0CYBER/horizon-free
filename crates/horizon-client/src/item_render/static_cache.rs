//! Memoisation of context-independent component-carrying stacks (renamed, enchanted, dyed,
//! trimmed, damaged, `custom_model_data`, `item_model` overrides, firework stars, and
//! `block_state` selects) within the shared [`crate::hud::HudAtlas::ITEM_CACHE_CAPACITY`] budget.
use super::{CachedStaticItem, ItemRenderer, stack_view};
use crate::fast_hash::FxHashMap;
use horizon_assets::item_model::{DisplayContext, StaticComponentMask};
use horizon_core::nbt::Tag;
use std::sync::{Arc, RwLockReadGuard};

/// Borrowed reader for one [`DisplayContext`]'s static item cache: holds the `RwLock` read guard
/// across a batch of items (dropped items, item frames), releasing and re-acquiring only on a
/// cold cache miss. Falls back to the freshly built item without blocking when the cache lock is
/// busy (for example, when another batch read guard for the same display is live on this thread).
pub struct StaticDisplayCache<'a> {
    renderer: &'a ItemRenderer,
    display: DisplayContext,
    guard: Option<RwLockReadGuard<'a, FxHashMap<String, Arc<CachedStaticItem>>>>,
    fallback: Option<Arc<CachedStaticItem>>,
}

impl<'a> StaticDisplayCache<'a> {
    pub(super) fn new(renderer: &'a ItemRenderer, display: DisplayContext) -> Self {
        Self {
            renderer,
            display,
            guard: renderer.static_cache[display.index()].try_read().ok(),
            fallback: None,
        }
    }

    /// Look up or populate `item` in this display context's static cache, returning a direct
    /// reference into the held cache guard (zero per-item locks, zero `Arc` clones, zero heap
    /// allocations on hit). Falls back to the built item without blocking when the cache lock is
    /// busy (for example, when another batch read guard for this display is live on the current
    /// thread). Returns `None` for air or any dynamic / foil / missing item.
    pub fn get(&mut self, item: &str) -> Option<&CachedStaticItem> {
        let lock = &self.renderer.static_cache[self.display.index()];
        if self.guard.is_none() {
            self.guard = lock.try_read().ok();
        }
        let present = self
            .guard
            .as_ref()
            .is_some_and(|cache| cache.contains_key(item));
        if present {
            return self
                .guard
                .as_ref()
                .and_then(|cache| cache.get(item))
                .map(Arc::as_ref);
        }
        if !self.renderer.is_static_item(item) {
            return None;
        }
        // Drop our read guard before baking or trying the write lock so there is never a
        // read-to-write upgrade deadlock on this thread.
        self.guard = None;
        let built = self.renderer.build_static_item(item, self.display)?;
        let fallback = match lock.try_write() {
            Ok(mut cache) => {
                if !cache.contains_key(item) && cache.len() >= self.renderer.cache_capacity {
                    cache.clear();
                }
                Arc::clone(cache.entry(item.to_owned()).or_insert(built))
            }
            Err(_) => built,
        };
        self.guard = lock.try_read().ok();
        if self
            .guard
            .as_ref()
            .is_some_and(|cache| cache.contains_key(item))
        {
            self.fallback = None;
            return self
                .guard
                .as_ref()
                .and_then(|cache| cache.get(item))
                .map(Arc::as_ref);
        }
        Some(Arc::as_ref(self.fallback.insert(fallback)))
    }
}

/// State of a single component in a [`StaticStackKey`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
enum ComponentPatch<T> {
    #[default]
    Default,
    Removed,
    Set(T),
}

/// Damage-related components read by `Broken`, `Damaged`, and `Damage` range models.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct DamageKey {
    damage: u32,
    explicit_zero_damage: bool,
    damage_removed: bool,
    max_damage: ComponentPatch<Tag>,
    unbreakable: ComponentPatch<()>,
}

/// Optional non-foil visual components tracked for context-independent item models.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct StaticStackExtras {
    dyed_color: ComponentPatch<i32>,
    trim_material: ComponentPatch<Arc<str>>,
    custom_model_data: ComponentPatch<Tag>,
    damage: Option<DamageKey>,
    firework_colors: ComponentPatch<Vec<u32>>,
    block_state: ComponentPatch<Tag>,
}

/// Complete resolved-state key for a context-independent component-carrying stack.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct StaticStackKey {
    item: Arc<str>,
    model_override: Option<String>,
    foil: bool,
    extras: Option<Box<StaticStackExtras>>,
}

enum StaticLookup {
    Plain,
    Key(StaticStackKey),
}

enum PatchState<'a> {
    Default,
    Removed,
    Set(&'a Tag),
}

/// Scan `data.other` in forward order (matching `components_tag` -> `stack_view` last-write-wins
/// semantics) for `key` and its `!` removal entry.
fn other_patch<'a>(
    data: &'a crate::item_data::StackData,
    key: &str,
    removed_key: &str,
) -> PatchState<'a> {
    let mut state = PatchState::Default;
    for (k, v) in &data.other {
        if k == key {
            state = PatchState::Set(v);
        } else if k == removed_key {
            state = PatchState::Removed;
        }
    }
    state
}

impl ItemRenderer {
    /// Fast path of [`Self::resolve_static`] for a live [`crate::items::ItemStack`]: memoises
    /// both plain stacks and context-independent component-carrying stacks (renamed, enchanted,
    /// dyed, trimmed, damaged, custom_model_data, model-override, firework star, block_state)
    /// under a complete resolved-state key. Returns `None` for air, empty stacks, active CIT
    /// rules, dynamic/context-dependent models, or unrepresentable components.
    pub fn resolve_static_stack(
        &self,
        stack: &crate::items::ItemStack,
        display: DisplayContext,
    ) -> Option<Arc<CachedStaticItem>> {
        if self.cit.is_some() || stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        if stack.damage == 0 && stack.data().is_none() && self.static_items.contains(&*stack.item) {
            return self.resolve_static(&stack.item, display);
        }
        let key = match self.static_stack_key(stack)? {
            StaticLookup::Plain => return self.resolve_static(&stack.item, display),
            StaticLookup::Key(key) => key,
        };
        let lock = &self.static_component_cache[display.index()];
        if let Ok(cache) = lock.try_read()
            && let Some(hit) = cache.get(&key)
        {
            return Some(Arc::clone(hit));
        }
        let built = self.build_static_stack(stack, display);
        if let Ok(mut cache) = lock.try_write() {
            if !cache.contains_key(&key) && cache.len() >= self.cache_capacity {
                cache.clear();
            }
            return Some(Arc::clone(cache.entry(key).or_insert(built)));
        }
        if let Ok(cache) = lock.try_read()
            && let Some(hit) = cache.get(&key)
        {
            return Some(Arc::clone(hit));
        }
        Some(built)
    }

    fn effective_foil(&self, stack: &crate::items::ItemStack) -> Option<bool> {
        let data = stack.data();
        match data.map(|d| {
            other_patch(
                d,
                "minecraft:enchantment_glint_override",
                "!minecraft:enchantment_glint_override",
            )
        }) {
            Some(PatchState::Set(tag)) => {
                let v = horizon_client_core::component_codec::nbt_component_to_json(
                    "minecraft:enchantment_glint_override",
                    tag,
                );
                return Some(v.as_bool().unwrap_or(false));
            }
            Some(PatchState::Removed) => {}
            None | Some(PatchState::Default) => {
                if let Some(default) = self.models.prototype_glint_override(&stack.item) {
                    return Some(default);
                }
            }
        }
        let enchanted = match data
            .map(|d| other_patch(d, "minecraft:enchantments", "!minecraft:enchantments"))
        {
            Some(PatchState::Set(_)) => return None,
            Some(PatchState::Removed) => false,
            None | Some(PatchState::Default) => {
                data.is_some_and(|d| !d.enchantments.is_empty())
                    || self.models.prototype_has_enchantments(&stack.item)
            }
        };
        if enchanted {
            return Some(true);
        }
        if &*stack.item == "minecraft:compass" {
            let has_tracker = match data.map(|d| {
                other_patch(
                    d,
                    "minecraft:lodestone_tracker",
                    "!minecraft:lodestone_tracker",
                )
            }) {
                Some(PatchState::Set(_)) => true,
                Some(PatchState::Removed) => false,
                None | Some(PatchState::Default) => {
                    self.models.prototype_has_lodestone_tracker(&stack.item)
                }
            };
            return Some(has_tracker);
        }
        Some(false)
    }

    fn static_stack_key(&self, stack: &crate::items::ItemStack) -> Option<StaticLookup> {
        let data = stack.data();
        let model_override =
            match data.map(|d| other_patch(d, "minecraft:item_model", "!minecraft:item_model")) {
                None | Some(PatchState::Default) => None,
                Some(PatchState::Removed) => return None,
                Some(PatchState::Set(Tag::String(s))) => {
                    let raw = s.to_string_lossy();
                    Some(horizon_assets::item_model::identifier(&raw).ok()?)
                }
                Some(PatchState::Set(_)) => return None,
            };
        let mask = match &model_override {
            Some(model_id) => *self.static_definitions.get(model_id)?,
            None => *self.static_component_items.get(&*stack.item)?,
        };
        let foil = if mask.contains(StaticComponentMask::FOIL) {
            self.effective_foil(stack)?
        } else {
            false
        };
        if !mask.has_extras() {
            if model_override.is_none() && !foil && self.static_items.contains(&*stack.item) {
                return Some(StaticLookup::Plain);
            }
            return Some(StaticLookup::Key(StaticStackKey {
                item: Arc::clone(&stack.item),
                model_override,
                foil,
                extras: None,
            }));
        }
        let mut extras = StaticStackExtras::default();
        if mask.contains(StaticComponentMask::DYE) {
            extras.dyed_color = match data
                .map(|d| other_patch(d, "minecraft:dyed_color", "!minecraft:dyed_color"))
            {
                Some(PatchState::Set(_)) => return None,
                Some(PatchState::Removed) => ComponentPatch::Removed,
                None | Some(PatchState::Default) => data
                    .and_then(|d| d.dyed_color)
                    .map_or(ComponentPatch::Default, ComponentPatch::Set),
            };
        }
        if mask.contains(StaticComponentMask::TRIM) {
            extras.trim_material =
                match data.map(|d| other_patch(d, "minecraft:trim", "!minecraft:trim")) {
                    Some(PatchState::Set(_)) => return None,
                    Some(PatchState::Removed) => ComponentPatch::Removed,
                    None | Some(PatchState::Default) => match data.and_then(|d| d.trim.as_ref()) {
                        None => ComponentPatch::Default,
                        Some((crate::item_data::trim::Holder::Named(mat), _)) => {
                            ComponentPatch::Set(Arc::clone(mat))
                        }
                        Some((crate::item_data::trim::Holder::Direct(_), _)) => return None,
                    },
                };
        }
        if mask.contains(StaticComponentMask::CUSTOM_MODEL_DATA) {
            extras.custom_model_data = match data.map(|d| {
                other_patch(
                    d,
                    "minecraft:custom_model_data",
                    "!minecraft:custom_model_data",
                )
            }) {
                Some(PatchState::Set(tag)) => ComponentPatch::Set(tag.clone()),
                Some(PatchState::Removed) => ComponentPatch::Removed,
                None | Some(PatchState::Default) => ComponentPatch::Default,
            };
        }
        if mask.contains(StaticComponentMask::DAMAGE) {
            if stack.damage == 0 && self.models.prototype_has_nonzero_damage(&stack.item) {
                return None;
            }
            let damage_removed =
                match data.map(|d| other_patch(d, "minecraft:damage", "!minecraft:damage")) {
                    Some(PatchState::Set(_)) => return None,
                    Some(PatchState::Removed) => true,
                    None | Some(PatchState::Default) => false,
                };
            let max_damage = match data
                .map(|d| other_patch(d, "minecraft:max_damage", "!minecraft:max_damage"))
            {
                Some(PatchState::Set(tag)) => ComponentPatch::Set(tag.clone()),
                Some(PatchState::Removed) => ComponentPatch::Removed,
                None | Some(PatchState::Default) => ComponentPatch::Default,
            };
            let unbreakable = match data
                .map(|d| other_patch(d, "minecraft:unbreakable", "!minecraft:unbreakable"))
            {
                Some(PatchState::Set(_)) => ComponentPatch::Set(()),
                Some(PatchState::Removed) => ComponentPatch::Removed,
                None | Some(PatchState::Default) => ComponentPatch::Default,
            };
            let explicit_zero_damage = data.is_some_and(|d| d.explicit_zero_damage);
            let damage_key = DamageKey {
                damage: stack.damage,
                explicit_zero_damage,
                damage_removed,
                max_damage,
                unbreakable,
            };
            if damage_key != DamageKey::default() {
                extras.damage = Some(damage_key);
            }
        }
        if mask.contains(StaticComponentMask::FIREWORK_EXPLOSION) {
            extras.firework_colors = match data.map(|d| {
                other_patch(
                    d,
                    "minecraft:firework_explosion",
                    "!minecraft:firework_explosion",
                )
            }) {
                Some(PatchState::Set(_)) => return None,
                Some(PatchState::Removed) => ComponentPatch::Removed,
                None | Some(PatchState::Default) => data
                    .and_then(|d| d.firework_explosion.as_ref())
                    .map_or(ComponentPatch::Default, |e| {
                        ComponentPatch::Set(e.colors.clone())
                    }),
            };
        }
        if mask.contains(StaticComponentMask::BLOCK_STATE) {
            extras.block_state = match data
                .map(|d| other_patch(d, "minecraft:block_state", "!minecraft:block_state"))
            {
                Some(PatchState::Set(tag)) => ComponentPatch::Set(tag.clone()),
                Some(PatchState::Removed) => ComponentPatch::Removed,
                None | Some(PatchState::Default) => ComponentPatch::Default,
            };
        }
        let extras = (extras != StaticStackExtras::default()).then(|| Box::new(extras));
        Some(StaticLookup::Key(StaticStackKey {
            item: Arc::clone(&stack.item),
            model_override,
            foil,
            extras,
        }))
    }

    fn build_static_stack(
        &self,
        stack: &crate::items::ItemStack,
        display: DisplayContext,
    ) -> Arc<CachedStaticItem> {
        let view = stack_view(stack);
        let state = self.resolve_with_rule(
            &view,
            display,
            None,
            None,
            0,
            &horizon_assets::item_model::NoEnv,
            None,
        );
        let bounding_box = state.bounding_box();
        Arc::new(CachedStaticItem {
            state,
            bounding_box,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{assert_states_bit_equal, build_static_cache_pack};
    use super::super::{NoHost, gui, stack_view};
    use crate::hud::Rect;
    use horizon_assets::item_model::{DisplayContext, FoilType, NoEnv};
    use horizon_core::nbt::Tag;
    use std::{collections::HashMap, sync::Arc};

    #[test]
    fn static_component_memo_matches_uncached_and_shares_non_visual_entries() {
        let dir = tempfile::tempdir().unwrap();
        let r = build_static_cache_pack(dir.path(), "test:item/a", false, false);

        let check = |stack: &crate::items::ItemStack, display: DisplayContext, label: &str| {
            let uncached = r.resolve(&stack_view(stack), display, None, None, 0, &NoEnv);
            let cached = r
                .resolve_static_stack(stack, display)
                .unwrap_or_else(|| panic!("{label}: expected static memo hit"));
            assert_states_bit_equal(&cached.state, &uncached, label);
            assert_eq!(
                cached.bounding_box,
                uncached.bounding_box(),
                "{label}: bbox"
            );
            cached
        };

        // 1. Renamed, lored, and damaged stacks of a plain-static item share the exact same
        //    cached entry as the plain stack (zero component-cache fragmentation).
        let plain = crate::items::ItemStack::new("test:widget", 1);
        let plain_cached = check(&plain, DisplayContext::Gui, "plain widget");

        let mut named = crate::items::ItemStack::new("test:widget", 1);
        named.data_mut().custom_name = Some(Tag::String("Excalibur".into()));
        named.data_mut().repair_cost = 7;
        named.damage = 5;
        let named_cached = check(&named, DisplayContext::Gui, "named+damaged widget");
        assert!(
            Arc::ptr_eq(&plain_cached, &named_cached),
            "non-visual components share the plain static cache entry"
        );

        let mut other_named = crate::items::ItemStack::new("test:widget", 1);
        other_named.data_mut().custom_name = Some(Tag::String("Sting".into()));
        other_named.data_mut().other.push((
            "minecraft:lore".into(),
            Tag::List(vec![Tag::String("Line 1".into())]),
        ));
        let other_named_cached = check(&other_named, DisplayContext::Gui, "lored widget");
        assert!(Arc::ptr_eq(&plain_cached, &other_named_cached));

        // 2. Enchanted stacks hit the component memo, mark `animated = true`, and share one
        //    entry regardless of enchantment type or custom name.
        let mut sharp = crate::items::ItemStack::new("test:widget", 1);
        sharp
            .data_mut()
            .enchantments
            .push((Arc::from("minecraft:sharpness"), 5));
        sharp.data_mut().custom_name = Some(Tag::String("Sharp".into()));
        let sharp_cached = check(&sharp, DisplayContext::Gui, "enchanted sharp");
        assert!(sharp_cached.state.animated);
        assert_eq!(sharp_cached.state.layers[0].foil, FoilType::Standard);
        assert!(!Arc::ptr_eq(&plain_cached, &sharp_cached));

        let mut smite = crate::items::ItemStack::new("test:widget", 1);
        smite
            .data_mut()
            .enchantments
            .push((Arc::from("minecraft:smite"), 3));
        let smite_cached = check(&smite, DisplayContext::Gui, "enchanted smite");
        assert!(
            Arc::ptr_eq(&sharp_cached, &smite_cached),
            "different enchantments on a static model share one glinted entry"
        );

        // `test:foil_apple` has prototype glint override; overriding it to false flips foil off.
        let foil_apple = crate::items::ItemStack::new("test:foil_apple", 1);
        let foil_cached = check(&foil_apple, DisplayContext::Gui, "foil apple");
        assert!(foil_cached.state.animated);
        let mut unglinted_apple = crate::items::ItemStack::new("test:foil_apple", 1);
        unglinted_apple
            .data_mut()
            .other
            .push(("minecraft:enchantment_glint_override".into(), Tag::Byte(0)));
        let unglinted_cached = check(&unglinted_apple, DisplayContext::Gui, "unglinted apple");
        assert!(!unglinted_cached.state.animated);
        assert_eq!(unglinted_cached.state.layers[0].foil, FoilType::None);

        // 3. Dyed stacks distinguish colors while sharing entries across different names.
        let mut dyed_red = crate::items::ItemStack::new("test:dyed", 1);
        dyed_red.data_mut().dyed_color = Some(0xFF0000);
        let dyed_red_a = check(&dyed_red, DisplayContext::Gui, "dyed red");
        let mut dyed_red_named = dyed_red.clone();
        dyed_red_named.data_mut().custom_name = Some(Tag::String("Red Tunic".into()));
        let dyed_red_b = check(&dyed_red_named, DisplayContext::Gui, "dyed red named");
        assert!(Arc::ptr_eq(&dyed_red_a, &dyed_red_b));

        let mut dyed_blue = crate::items::ItemStack::new("test:dyed", 1);
        dyed_blue.data_mut().dyed_color = Some(0x0000FF);
        let dyed_blue_cached = check(&dyed_blue, DisplayContext::Gui, "dyed blue");
        assert_ne!(
            dyed_red_a.state.layers[0].tints,
            dyed_blue_cached.state.layers[0].tints
        );

        // 4. Trimmed stacks distinguish trim material while sharing across different patterns/names.
        let untrimmed = crate::items::ItemStack::new("test:trimmed", 1);
        let untrimmed_cached = check(&untrimmed, DisplayContext::Gui, "untrimmed");
        let mut gold_coast = crate::items::ItemStack::new("test:trimmed", 1);
        gold_coast.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
        let gold_coast_cached = check(&gold_coast, DisplayContext::Gui, "trimmed gold coast");
        let mut gold_dune = crate::items::ItemStack::new("test:trimmed", 1);
        gold_dune.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:dune".into()));
        let gold_dune_cached = check(&gold_dune, DisplayContext::Gui, "trimmed gold dune");
        assert!(Arc::ptr_eq(&gold_coast_cached, &gold_dune_cached));
        assert_ne!(
            untrimmed_cached.state.layers[0].particle,
            gold_coast_cached.state.layers[0].particle
        );

        // 5. `custom_model_data` condition + tint caches cleanly per value.
        let cmd_plain = crate::items::ItemStack::new("test:cmd", 1);
        let cmd_plain_cached = check(&cmd_plain, DisplayContext::Gui, "cmd plain");
        let mut cmd_on = crate::items::ItemStack::new("test:cmd", 1);
        cmd_on.data_mut().other.push((
            "minecraft:custom_model_data".into(),
            Tag::compound([
                ("flags", Tag::List(vec![Tag::Byte(1)])),
                ("colors", Tag::List(vec![Tag::Int(0x12_34_56)])),
            ]),
        ));
        let cmd_on_cached = check(&cmd_on, DisplayContext::Gui, "cmd on");
        assert_ne!(
            cmd_plain_cached.state.layers[0].particle,
            cmd_on_cached.state.layers[0].particle
        );

        // 6. Damage-sensitive `Broken` condition distinguishes intact vs broken.
        let intact = crate::items::ItemStack::new("test:breakable", 1);
        let intact_cached = check(&intact, DisplayContext::Gui, "breakable intact");
        let mut broken = crate::items::ItemStack::new("test:breakable", 1);
        broken.damage = 9;
        let broken_cached = check(&broken, DisplayContext::Gui, "breakable broken");
        assert_ne!(
            intact_cached.state.layers[0].particle,
            broken_cached.state.layers[0].particle
        );

        // 7. `minecraft:item_model` override caches cleanly for static targets and bypasses
        //    dynamic targets.
        let mut overridden = crate::items::ItemStack::new("test:widget", 1);
        overridden.data_mut().other.push((
            "minecraft:item_model".into(),
            Tag::String("test:composite".into()),
        ));
        let overridden_cached = check(&overridden, DisplayContext::Gui, "item_model override");
        assert_eq!(overridden_cached.state.layers.len(), 2);

        let mut dyn_override = crate::items::ItemStack::new("test:widget", 1);
        dyn_override.data_mut().other.push((
            "minecraft:item_model".into(),
            Tag::String("test:bow".into()),
        ));
        assert!(
            r.resolve_static_stack(&dyn_override, DisplayContext::Gui)
                .is_none(),
            "dynamic item_model override must bypass static memo"
        );

        // 8. A model selecting on `minecraft:custom_name` must conservatively bypass.
        let mut named_select = crate::items::ItemStack::new("test:named_select", 1);
        named_select.data_mut().custom_name = Some(Tag::String("Special".into()));
        assert!(
            r.resolve_static_stack(&named_select, DisplayContext::Gui)
                .is_none()
        );
    }

    #[test]
    fn item_render_caches_stay_within_shared_atlas_capacity_under_churn() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = build_static_cache_pack(dir.path(), "test:item/a", false, false);

        // Default capacity is derived from `HudAtlas::ITEM_CACHE_CAPACITY`.
        assert_eq!(
            r.cache_capacity(),
            crate::hud::HudAtlas::ITEM_CACHE_CAPACITY
        );

        // Use a small shared bound to exercise eviction across all caches deterministically.
        const CAP: usize = 8;
        r.set_cache_capacity(CAP);

        // 1. Component static cache stays bounded under heavy dye churn.
        for rgb in 0..(CAP * 4) as i32 {
            let mut stack = crate::items::ItemStack::new("test:dyed", 1);
            stack.data_mut().dyed_color = Some(rgb);
            let cached = r
                .resolve_static_stack(&stack, DisplayContext::Gui)
                .expect("dyed stack hits component memo");
            assert_eq!(
                cached.state.layers[0].tints[0],
                (rgb | (0xFF00_0000u32 as i32))
            );
            let len = r.static_component_cache[DisplayContext::Gui.index()]
                .read()
                .unwrap()
                .len();
            assert!(
                len <= CAP,
                "static_component_cache len {len} exceeded {CAP}"
            );
        }

        // 2. `gui_drawn` shares the exact same capacity bound under position churn.
        let widget = r
            .resolve_static_stack(
                &crate::items::ItemStack::new("test:widget", 1),
                DisplayContext::Gui,
            )
            .unwrap();
        let sprites = HashMap::from([(
            "test:item/a".to_owned(),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 16,
                h: 16,
            },
        )]);
        for i in 0..(CAP * 4) {
            let mut batch = crate::hud::HudBatch::scratch([640, 480]);
            gui::draw(
                &widget.state,
                &r,
                &sprites,
                &NoHost,
                &mut batch,
                (i * 18) as f32,
                0.0,
                0.0,
                1.0,
                0.75,
            );
            let len = r.gui_drawn.lock().unwrap().len();
            assert!(len <= CAP, "gui_drawn len {len} exceeded {CAP}");
        }
        assert!(r.gui_drawn.lock().unwrap().len() > 0);

        // 3. `baked` cache stays bounded under model-key churn and invalidates `gui_drawn`
        //    whenever it resets so pointer-keyed GUI entries cannot alias freed models.
        let epoch_before = r.baked_epoch();
        for i in 0..(CAP * 3) {
            let _ = r.bake(&format!("test:churn_model_{i}"));
            let len = r.baked.read().unwrap().len();
            assert!(len <= CAP, "baked len {len} exceeded {CAP}");
        }
        assert!(
            r.baked_epoch() > epoch_before,
            "baked reset bumps baked_epoch"
        );
        assert_eq!(
            r.gui_drawn.lock().unwrap().len(),
            0,
            "baked reset clears gui_drawn to prevent stale pointer keys"
        );
    }
}
