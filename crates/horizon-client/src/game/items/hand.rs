//! The local player's hand: clicks and held attack through
//! `horizon_client::first_person` (`Minecraft.startAttack` /
//! `continueAttack`, `MultiPlayerGameMode` block breaking), the arm swing
//! (`LivingEntity.SwingState`) and the first-person equip heights
//! (`FirstPersonHandsAndItems`) with the item swap ticker they read.
use super::{Game, Mining, Screen, minecarts::CartKind};
use horizon_client::{
    Result,
    attack_strength::HeldStack,
    first_person::{Hand, HandWorld, Hit, SwingAnimation, UseResult, swing_duration},
    input_queue::{ClickQueue, HOTBAR_SLOTS, HotbarQueue, InputQueue, QueueLimits},
    interaction_input::{Button, click_queue},
    items::ItemStack,
};
use std::cell::{Cell, LazyCell};

thread_local! {
    /// Nesting depth of `can_harvest_block`, `player_harvest_check`, and `player_break_speed`
    /// hook dispatches on this thread. `PlayerRef::destroy_progress` returns `None` while nonzero
    /// so a listener cannot re-enter itself without bound.
    static DESTROY_PROGRESS_HOOK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct DestroyProgressHookGuard;

impl DestroyProgressHookGuard {
    fn enter() -> Self {
        DESTROY_PROGRESS_HOOK_DEPTH.with(|depth| depth.set(depth.get() + 1));
        Self
    }
}

impl Drop for DestroyProgressHookGuard {
    fn drop(&mut self) {
        DESTROY_PROGRESS_HOOK_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Window-owned click state. Guest turns borrow a player's actions, never
/// the local key queues or the progress of a physical mouse press.
pub(super) struct HandInput {
    pub(super) clicks: horizon_client::first_person::Clicks<Option<ItemStack>>,
    pub(super) hotbar: HotbarInput,
    pub(super) attack: ClickQueue,
    pub(super) use_item: ClickQueue,
}

impl Default for HandInput {
    fn default() -> Self {
        Self {
            clicks: Default::default(),
            hotbar: Default::default(),
            attack: click_queue(Button::Attack),
            use_item: click_queue(Button::Use),
        }
    }
}

impl HandInput {
    fn clear_buttons(&mut self) {
        self.attack.clear();
        self.use_item.clear();
    }

    fn release_all(&mut self) {
        self.clicks.miss_time = 10000;
        self.clear_buttons();
        self.hotbar.clear();
    }

    /// A callback may queue more presses. Don't overwrite a queue whose
    /// reported count the callback left alone.
    fn replace_counts(&mut self, vanilla: mod_api::ClickInput, input: mod_api::ClickInput) {
        if input.attack_clicks != vanilla.attack_clicks {
            self.attack.set_count(input.attack_clicks);
        }
        if input.use_clicks != vanilla.use_clicks {
            self.use_item.set_count(input.use_clicks);
        }
    }
}
/// The bounds of `HotbarInput::presses` (mod `ClientHost::click_mapping`): each drain takes 64
/// number keys, FIFO, and 1024 wait at most.
pub(super) const HOTBAR_PRESSES: QueueLimits = QueueLimits {
    name: "number keys",
    max_len: 1024,
    per_tick: 64,
};
/// The bounds of each slot in `HotbarInput::physical`: each tick consumes at most one
/// click per key in ascending slot order (`0..9`), and each slot holds 1024 clicks at most.
pub(super) const PHYSICAL_HOTBAR_PRESSES: QueueLimits = QueueLimits {
    name: "number keys",
    max_len: 1024,
    per_tick: 1,
};
use horizon_core::geometry::{Aabb, Vec3};

pub(super) struct HotbarInput {
    /// Number keys queued by mods via `ClientHost::click_mapping`: FIFO, 64 per drain, 1,024 max.
    pub(super) presses: InputQueue<(u64, usize)>,
    /// Physical keyboard/gamepad hotbar number keys (`keyHotbarSlots[i].consumeClick`):
    /// `Minecraft.handleKeybinds` visits slots `0..9` in ascending order, at most once per slot
    /// per tick.
    pub(super) physical: HotbarQueue,
    /// Shared arrival order for physical and mod clicks.
    seq: u64,
    stamps: [std::collections::VecDeque<u64>; HOTBAR_SLOTS],
    /// Set while a mod's `ClientHost::click_mapping` runs `key_pressed`: its number keys
    /// queue into `presses` instead of `physical`.
    pub(super) mod_click: bool,
}

impl Default for HotbarInput {
    fn default() -> Self {
        Self {
            presses: InputQueue::new(HOTBAR_PRESSES),
            physical: HotbarQueue::new(PHYSICAL_HOTBAR_PRESSES),
            seq: 0,
            stamps: Default::default(),
            mod_click: false,
        }
    }
}

impl HotbarInput {
    pub(super) fn press(&mut self, slot: usize) {
        if self.mod_click {
            self.presses.push((self.seq, slot));
        } else {
            let before = self.physical.count(slot);
            self.physical.push(slot);
            if self.physical.count(slot) <= before {
                return;
            }
            self.stamps[slot].push_back(self.seq);
        }
        self.seq += 1;
    }

    /// Keep physical arrival positions among FIFO mod presses, but assign the physical
    /// slots in ascending order. Only the last selection is observable.
    fn take_slot(&mut self) -> Option<usize> {
        let mut last_slot = None;
        let mut latest = None;
        for slot in self.physical.take_tick() {
            last_slot = Some(slot);
            latest = latest.max(self.stamps[slot].pop_front());
        }
        match self.presses.take_tick().last().copied() {
            Some((stamp, slot)) if Some(stamp) > latest => Some(slot),
            _ => last_slot,
        }
    }

    pub(super) fn clear(&mut self) {
        self.presses.clear();
        self.physical.clear();
        self.stamps
            .iter_mut()
            .for_each(std::collections::VecDeque::clear);
    }
}

/// The point a `ServerboundInteractPacket` carries: `EntityHitResult.getLocation()
/// - entity.position()`, measured from the entity's feet, as
/// `MultiPlayerGameMode.interact` computes it.
pub(super) fn interact_location(point: Vec3, feet: Vec3) -> [f64; 3] {
    [point.x - feet.x, point.y - feet.y, point.z - feet.z]
}

/// The off hand's place in `visible_hands` (the main hand uses its hotbar slot).
const OFFHAND: usize = usize::MAX;

/// `AttackRange.effectiveMinRange`, `effectiveMaxRange` (for a player) and
/// `hitboxMargin` of an `attack_range` component.
pub(super) fn attack_reach(range: &serde_json::Value, creative: bool) -> (f32, f32, f32) {
    let value = |key: &str, default: f32| range[key].as_f64().map_or(default, |v| v as f32);
    let (min, max) = if creative {
        (
            value("min_creative_reach", 0.0),
            value("max_creative_reach", 5.0),
        )
    } else {
        (value("min_reach", 0.0), value("max_reach", 3.0))
    };
    (min, max, value("hitbox_margin", 0.3))
}

/// `AttackRange.effectiveMinRange` and `effectiveMaxRange` for the ray's source.
fn attack_reach_for_actor(
    range: &serde_json::Value,
    player: bool,
    creative: bool,
) -> (f32, f32, f32) {
    let (mut min, mut max, margin) = attack_reach(range, creative);
    if !player {
        let factor = range["mob_factor"].as_f64().unwrap_or(1.0) as f32;
        min *= factor;
        max *= factor;
    }
    (min, max, margin)
}

fn v3(v: [f64; 3]) -> Vec3 {
    Vec3::new(v[0], v[1], v[2])
}

/// `LocalPlayer.raycastHitResult` with an item that has an attack range
/// (`AttackRange.getClosesetHit`): the distance from the eye to the nearest
/// box hit along the item's own `reach`, which goes past the plain pick's
/// 3 blocks (a spear's 4.5). A miss falls back to the plain pick (`None`).
fn reach_pick(
    boxes: &[(usize, Aabb)],
    eye: Vec3,
    look: Vec3,
    movement: Vec3,
    reach: (f32, f32, f32),
    clip: impl Fn(Vec3, Vec3) -> Option<Vec3>,
) -> Option<f64> {
    super::spear::hits_in_reach(boxes, eye, look, movement, reach, clip)
        .into_iter()
        .map(|(_, at)| eye.distance_squared(at).sqrt())
        .reduce(f64::min)
}

/// `AttackRange.isInRange`: float bounds, then inclusive double comparison.
fn attack_range_contains(range: &serde_json::Value, distance: f64, creative: bool) -> bool {
    let (min, max, margin) = attack_reach(range, creative);
    in_attack_range(distance, (min, max, margin), 0.0)
}

/// `FirstPersonHandsAndItems.shouldInstantlyReplaceVisibleItem`'s
/// `ItemStack.matchesIgnoringComponents(visible, held,
/// DataComponentType::ignoreSwapAnimation)` for one hand: the same
/// stack object, or an equal one, whose damage (the one component built
/// with `ignoreSwapAnimation`) may differ. The caller's other half of
/// vanilla's test — a held stack whose model plays no swap animation
/// (`ItemModelResolver.shouldPlaySwapAnimation`) — is shown at once too.
///
/// A stack that stays in its slot with the same item is the same object,
/// whatever its count or damage (vanilla shrinks, grows and damages it in
/// place), unless the slot was `replaced` by one the hand doesn't show yet:
/// swapping the hands (`setItemInHand`, and the server's slot updates that
/// answer it) puts another object in both (#2866).
fn shows_held_stack(
    visible: &(usize, Option<ItemStack>),
    held: &(usize, Option<ItemStack>),
    replaced: bool,
) -> bool {
    let same_object = visible.0 == held.0 && !replaced;
    match (&visible.1, &held.1) {
        (Some(a), Some(b)) if same_object => a.item == b.item,
        (a, b) => matches_for_swap(a.as_ref(), b.as_ref()),
    }
}

/// `ItemStack.matchesIgnoringComponents(a, b,
/// DataComponentType::ignoreSwapAnimation)`: the same count, item and
/// components but damage.
pub(super) fn matches_for_swap(a: Option<&ItemStack>, b: Option<&ItemStack>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.count == b.count && a.item == b.item && a.extra == b.extra,
        _ => false,
    }
}

/// Whether a living hit at `living` is the crosshair's target: before any block
/// and no non-living entity at the same or a nearer distance.
fn crosshair_living_visible(living: f64, block: Option<f64>, other: Option<f64>) -> bool {
    block.is_none_or(|b| b > living) && !other.is_some_and(|o| o <= living)
}

/// `AttackRange.isInRange(attacker, box, buffer)` with the reach of
/// `attack_reach` (or `AttackRange.defaultFor`'s, from the entity interaction
/// range): the eye's distance to the box, inclusive.
fn in_attack_range(distance: f64, (min, max, margin): (f32, f32, f32), buffer: f64) -> bool {
    mod_api::ItemAttackRange {
        min,
        max,
        hitbox_margin: margin,
    }
    .contains(distance, buffer)
}

struct EntityReachRestore<'a>(&'a Cell<Option<f64>>, Option<f64>);
impl Drop for EntityReachRestore<'_> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}
/// Temporarily widen entity picking for block occlusion, restoring nested picks on
/// return and unwind.
pub(super) fn with_entity_reach<T>(
    slot: &Cell<Option<f64>>,
    reach: f64,
    pick: impl FnOnce() -> T,
) -> T {
    let _restore = EntityReachRestore(slot, slot.replace(Some(reach)));
    pick()
}

impl Game<'_> {
    /// `getAttributeValue` of an interaction range of the player in place (a
    /// guest swapped in on a server): creative's modifiers are on it
    /// (`update_player_attributes`), as are `/attribute`'s and the items'.
    pub(super) fn interaction_range(&self, attribute: &str, survival: f64, creative: f64) -> f64 {
        let otherwise = if self.creative { creative } else { survival };
        self.player
            .as_ref()
            .and_then(|p| p.attribute_value(attribute))
            .unwrap_or(otherwise)
    }

    /// Live `Player.entityInteractionRange` (3.0 in survival, 5.0 in creative).
    pub(super) fn entity_interaction_range(&self) -> f64 {
        self.crosshair
            .reach_or(|| self.interaction_range("minecraft:entity_interaction_range", 3.0, 5.0))
    }

    /// Live `Player.blockInteractionRange` (4.5 in survival, 5.0 in creative).
    pub(super) fn block_interaction_range(&self) -> f64 {
        self.interaction_range("minecraft:block_interaction_range", 4.5, 5.0)
    }

    /// A stack's `minecraft:attack_range` component, falling back to the spear's
    /// default reach (`spear::REACH`) for spear items unless explicitly removed.
    pub(super) fn attack_range_component(&self, stack: &ItemStack) -> Option<serde_json::Value> {
        let view_stack = horizon_client::item_render::stack_view_shared(stack);
        let view = self.pack.item_renderer.models.components_view(&view_stack);
        if let Some(val) = view.get("minecraft:attack_range") {
            return Some(val.clone());
        }
        if stack
            .data()
            .is_some_and(|d| d.other("!minecraft:attack_range").is_some())
        {
            return None;
        }
        horizon_client::spear::Kinetic::of(&stack.item).map(|_| {
            serde_json::json!({
                "min_reach": horizon_client::spear::REACH.min,
                "max_reach": horizon_client::spear::REACH.max,
                "min_creative_reach": horizon_client::spear::REACH.min_creative,
                "max_creative_reach": horizon_client::spear::REACH.max_creative,
                "hitbox_margin": horizon_client::spear::REACH.hitbox_margin,
                "mob_factor": horizon_client::spear::REACH.mob_factor,
            })
        })
    }

    /// ServerGamePacketListenerImpl.handleAttack's
    /// `Player.isWithinAttackRange(mainHandItem, box, 3.0)` for the player in
    /// place: the held item's `attack_range`, else `AttackRange.defaultFor`
    /// (0 to the entity interaction range, no margin). Out of range, vanilla
    /// drops the attack without a word.
    pub(super) fn within_attack_range(&self, target: &Aabb) -> bool {
        let Some(eye) = self.eye_position() else {
            return false;
        };
        let default = self.entity_interaction_range();
        let reach = self.stack_attack_range(self.held(), true, self.creative, default);
        let distance = horizon_client::lan::guest::eye_to_aabb_distance_squared(eye, target).sqrt();
        reach.contains(distance, 3.0)
    }

    /// The same effective component view for a detached stack and normal held-stack attacks.
    pub(super) fn stack_attack_range(
        &self,
        stack: Option<&ItemStack>,
        player: bool,
        creative: bool,
        default: f64,
    ) -> mod_api::ItemAttackRange {
        let range = stack.and_then(|stack| {
            self.pack
                .item_renderer
                .models
                .components_view(&horizon_client::item_render::stack_view_shared(stack))
                .get("minecraft:attack_range")
                .cloned()
        });
        let (min, max, hitbox_margin) = range.as_ref().map_or((0.0, default as f32, 0.0), |r| {
            attack_reach_for_actor(r, player, creative)
        });
        mod_api::ItemAttackRange {
            min,
            max,
            hitbox_margin,
        }
    }

    /// `Player.isWithinEntityInteractionRange(box, buffer)` for the player in
    /// place (ServerGamePacketListenerImpl.handleInteract, with 3).
    pub(super) fn within_entity_interaction_range(&self, target: &Aabb, buffer: f64) -> bool {
        let Some(eye) = self.eye_position() else {
            return false;
        };
        let range = self.entity_interaction_range() + buffer;
        horizon_client::lan::guest::eye_to_aabb_distance_squared(eye, target) < range * range
    }

    /// A slot of the inventory (`OFFHAND_SLOT` for the off hand) was set to
    /// a new stack: the hand holding it compares it as another `ItemStack`
    /// (`shows_held_stack`) until the hand shows the held stack again.
    pub(super) fn hand_stack_replaced(&mut self, slot: usize) {
        if slot == self.selected {
            self.hands_replaced[0] = true;
        }
        if slot == super::shield::OFFHAND_SLOT {
            self.hands_replaced[1] = true;
        }
    }
    /// Opening a screen stops breaking before the next game tick (which may pause).
    pub(super) fn stop_mining(&mut self) {
        if self.hand_input.clicks.destroying.active {
            let pos = self.hand_input.clicks.destroying.pos;
            let state = self.world.block(pos[0], pos[1], pos[2]);
            self.tutorial_destroy(state, -1.0);
        }
        let mut destroying = std::mem::take(&mut self.hand_input.clicks.destroying);
        destroying.stop(&mut GameHands {
            game: self,
            error: None,
        });
        self.hand_input.clicks.destroying = destroying;
        self.hand_input.clear_buttons();
        self.request_remote_mining_stop();
        self.mining = None;
    }
    /// Mirror the local swing onto the player model, so a frame drawn before
    /// the next `tick_player_model` reads the live swing state: set the moment
    /// a swing starts, and cleared the moment `tick_hand` expires it, even on
    /// a tick whose model update is skipped.
    fn sync_swing_mirror(&mut self) {
        let swing_right_arm = self
            .swing
            .swinging()
            .then(|| (self.swing.attack_hand() == Hand::Main) != self.settings.main_hand_left);
        let animation = self.swing.current.map(|c| c.animation).unwrap_or_default();
        if let Some(m) = self.player_model.as_mut() {
            m.extra.swing_right_arm = swing_right_arm;
            m.extra.swing_stab = animation.kind == 2;
            m.anim.swing_animation = animation;
        }
    }
    /// `LivingEntity.swing` with `getModifiedSwingDuration`: the item's
    /// `on_entity_swing` Part first, which may keep the swing from starting.
    pub(super) fn swing_hand(&mut self, hand: Hand, animation: SwingAnimation) {
        self.try_swing_hand(hand, animation);
    }
    /// Returns false when the interaction policy or item vetoes the swing and its packet.
    pub(super) fn try_swing_hand(&mut self, hand: Hand, animation: SwingAnimation) -> bool {
        if self
            .remote
            .as_ref()
            .is_some_and(|r| !r.interaction_swing[usize::from(hand == Hand::Off)])
        {
            return false;
        }
        if self.native_entity_swing_event(hand) {
            return false;
        }
        self.swings_asked += 1;
        let effects = &self.potions.effects;
        let dig_speed = effects
            .amplifier("haste")
            .max(effects.amplifier("conduit_power"));
        let fatigue = effects.amplifier("mining_fatigue");
        let duration = swing_duration(animation, dig_speed, fatigue);
        // Ahead of the real swing's own rule: the drawn one restarts by its own duration.
        self.draw_swing(hand, animation, duration);
        if self.swing.start_if_able(hand, animation, duration) {
            self.sync_swing_mirror();
            self.swings_started += 1;
            if let Some(r) = self.remote.as_ref()
                && r.session.is_recording()
            {
                let pkt = horizon_protocol::packets::play::Clientbound::SwingAnimation(
                    horizon_protocol::packets::play::SwingAnimation {
                        id: r.entity_id,
                        hand: if hand == Hand::Off { 1 } else { 0 },
                        kind: animation.kind as i32,
                        duration,
                    },
                );
                r.session.record_clientbound(&pkt);
            }
        }
        true
    }
    /// `ItemStack.getAttackAnimation` of the held item: how the arm moves for a blow, or for a
    /// block it breaks.
    pub(super) fn attack_animation(&self) -> SwingAnimation {
        self.swing_animation(self.held(), "minecraft:attack_animation")
    }
    fn swing_animation(&self, stack: Option<&ItemStack>, component: &str) -> SwingAnimation {
        stack.map_or(SwingAnimation::DEFAULT, |stack| {
            SwingAnimation::of(&self.pack.item_renderer.models, stack, component)
        })
    }
    /// Runs a right click. Before any use, `Minecraft.startUseItem` asks the hand's stack how it
    /// swings (`ItemStack.getInteractAnimation`).
    pub(super) fn with_use_animations<T>(&mut self, click: impl FnOnce(&mut Self) -> T) -> T {
        let own = [self.stack_in(self.selected), self.offhand.as_ref()]
            .map(|stack| self.swing_animation(stack, "minecraft:interact_animation"));
        let prior = self.click_animations.replace(own);
        let out = click(self);
        self.click_animations = prior;
        out
    }
    /// `swing(hand)` for the hand that acts: in a right click the way its stack asks for.
    pub(super) fn swing_arm(&mut self) {
        if self.fake_action.suppress_swing() {
            return;
        }
        if let Some(own) = self.click_animations {
            self.swing_hand(self.hand, own[usize::from(self.hand == Hand::Off)]);
        }
    }
    /// `swing_arm` for a use whose result is `SwingSource.PREDICTED`: the
    /// player's client swings by itself, so a server keeps it to the others.
    pub(super) fn swing_arm_predicted(&mut self) {
        let before = self.swings_started;
        self.swing_arm();
        if self.swings_started != before {
            self.predicted_swings += 1;
        }
    }
    /// `Player.resetAttackStrengthTicker`.
    pub(super) fn reset_attack_strength(&mut self) {
        self.attack_ticks = 0;
        self.hand_strength.reset();
    }
    /// `Minecraft.tick`'s `pick`, then `handleKeybinds`' number keys: the
    /// tick's clicks act on what the item held before the keys picked (a
    /// spear's 4.5 blocks), with the item the keys select (attribute
    /// swapping a spear's reach onto a mace).
    pub(super) fn pick_tick_targets(&mut self) {
        self.tick_selected = self.selected;
        self.cache_tick_targets();
        self.select_queued_hotbar();
    }
    /// The block and mob the tick's clicks act on, with the selected item.
    pub(in crate::game) fn cache_tick_targets(&mut self) {
        self.ask_crosshair();
        let hit = self.pick();
        self.crosshair.begin_tick(hit);
        if hit.is_some() && self.entity_hides_block() {
            self.crosshair
                .block
                .set(crate::game::client_targeting::Pick::Fixed(None));
        }
        self.crosshair.mob = super::client_targeting::Pick::Fixed(self.tick_mob_pick());
    }
    /// GameRenderer.pick: the entity ray runs to the block hit (out to the larger range), and
    /// filterHitResult turns an entity past the entity range into a miss. An entity between the
    /// crosshair and a block in reach but out of reach itself hides that block: the click neither
    /// uses nor mines it.
    pub(super) fn entity_hides_block(&self) -> bool {
        let block_reach = self.block_interaction_range();
        let entity_reach = self.entity_interaction_range();
        block_reach > entity_reach
            && self
                .crosshair
                .with_reach(block_reach, || {
                    // Attack and use classify objects differently and each runs targeting
                    // hooks. Only the mob ray is identical, including a miss at this reach.
                    let mob = LazyCell::new(|| self.mob_hit());
                    [true, false]
                        .into_iter()
                        .filter_map(|attacking| self.crosshair_entity_with_mob(attacking, || *mob))
                        .map(|p| p.distance)
                        .reduce(f64::min)
                })
                .is_some_and(|d| d > entity_reach)
    }
    /// The mob the tick's clicks act on: within the held item's `attack_range`, else the
    /// entity reach. Read while no tick's mob is cached.
    pub(in crate::game) fn tick_mob_pick(&self) -> Option<(usize, f64, [f64; 3])> {
        let range = self.active_attack_range();
        let mob = match range.filter(|_| self.crosshair_answer.get().is_none()) {
            Some(range) => self.attack_range_pick(&range),
            None => None,
        };
        mob.unwrap_or_else(|| self.mob_hit())
    }
    /// `handleKeybinds`' number keys (`keyHotbarSlots[i].consumeClick`).
    ///
    /// Keep the arrival positions of physical presses among FIFO mod clicks, but
    /// assign physical slots in ascending order. Only the final selection is observable.
    pub(super) fn select_queued_hotbar(&mut self) {
        let next = self.hand_input.hotbar.take_slot();
        if let Some(slot) = next
            && slot != self.selected
        {
            self.selected = slot;
            self.legacy_block_suppressed = None;
        }
    }
    /// The tick's clicks are done: later picks follow the crosshair again.
    pub(super) fn release_tick_targets(&mut self) {
        self.crosshair.release();
        self.hand_input.hotbar.physical.end_tick();
    }
    /// `Minecraft.startAttack` on an entity: a main-hand item with an
    /// `attack_range` attacks only a hit inside it.
    pub(super) fn held_range_allows(&self, distance: f64) -> bool {
        let range = self
            .held()
            .and_then(|stack| self.attack_range_component(stack));
        range.is_none_or(|r| attack_range_contains(&r, distance, self.creative))
    }
    /// `LocalPlayer.raycastHitResult`'s item (`getActiveItem`: the one in
    /// use, else the main hand's) `attack_range` component.
    pub(super) fn active_attack_range(&self) -> Option<serde_json::Value> {
        let active = self
            .using
            .and_then(|(slot, _)| self.inventory.get(slot).and_then(Option::as_ref))
            .or_else(|| self.held())?;
        self.attack_range_component(active)
    }
    /// `AttackRange.getClosesetHit` against the mobs `mob_hit` can pick
    /// (`EntitySelector.CAN_BE_PICKED`), as `raycastHitResult` reads it: the
    /// nearest mob hit within the item's reach; no mob when the clip met a
    /// block within the block reach (`getHitEntitiesAlong`'s block result,
    /// kept by `filterHitResult`); `None` on a miss, where the plain pick
    /// decides.
    pub(super) fn attack_range_pick(
        &self,
        range: &serde_json::Value,
    ) -> Option<Option<(usize, f64, [f64; 3])>> {
        let eye = v3(self.eye_position()?);
        let look = v3(super::view_vector(self.yaw, self.pitch));
        let reach = attack_reach(range, self.creative);
        let boxes: Vec<_> = self.pickable_mobs().map(|(i, m)| (i, m.bounds())).collect();
        let hit =
            self.attack_range_pick_from(&boxes, eye, look, self.known_player_movement(), reach)?;
        Some(hit.map(|(i, at)| {
            (
                i,
                eye.distance_squared(at).sqrt(),
                interact_location(at, self.mobs[i].position),
            )
        }))
    }

    /// The mob part of `EntitySelector.CAN_BE_PICKED`, excluding the
    /// camera entity and anything riding the same root vehicle.
    fn pickable_mobs(&self) -> impl Iterator<Item = (usize, &horizon_client::mobs::Mob)> {
        // The camera root vehicle and the passenger links are resolved once
        // for the whole filter, not once per mob.
        let camera_root = self.camera_root_vehicle();
        let parents = self.vehicle_parents(camera_root);
        self.mobs.iter().enumerate().filter(move |(_, m)| {
            !m.removed
                && !m.extra.spectator
                && !camera_root.is_some_and(|root| {
                    super::pick_entity::root_with_parents(m.id, &|id| parents.get(&id).copied())
                        == root
                })
        })
    }

    /// `AttackRange.getClosesetHit` compares squared distances from the eye.
    /// Keep the caller's key and the world point, distinguishing a blocking
    /// surface from a miss so only the latter falls back to a plain pick.
    fn attack_range_pick_from(
        &self,
        boxes: &[(usize, Aabb)],
        eye: Vec3,
        look: Vec3,
        movement: Vec3,
        reach: (f32, f32, f32),
    ) -> Option<Option<(usize, Vec3)>> {
        let clip = |from: Vec3, to: Vec3| {
            let length = from.distance_squared(to).sqrt();
            let d = to.subtract(from).scale(1.0 / length);
            (length > 0.0)
                .then(|| self.clip_crosshair_ray([from.x, from.y, from.z], [d.x, d.y, d.z], length))
                .flatten()
                .map(|hit| Vec3::new(hit.point[0], hit.point[1], hit.point[2]))
        };
        let nearest = super::spear::hits_in_reach(boxes, eye, look, movement, reach, clip)
            .into_iter()
            .reduce(|a, b| {
                if eye.distance_squared(b.1) < eye.distance_squared(a.1) {
                    b
                } else {
                    a
                }
            });
        if nearest.is_some() {
            return Some(nearest);
        }
        let to = eye.add_vector(look.scale(f64::from(reach.1) + movement.dot(look).max(0.0)));
        clip(eye, to)
            .is_some_and(|block| {
                eye.distance_squared(block) <= self.block_interaction_range().powi(2)
            })
            .then_some(None)
    }
    /// The attack and use part of `Minecraft.tick` for the local player:
    /// attack clicks since the last tick and the held attack button.
    pub(super) fn tick_local_hand(&mut self) -> Result<()> {
        if self.screen == Screen::Playing && self.title.is_none() && self.sleeping.is_none() {
            // Up to each queue's bound; the rest act on the next ticks.
            let mut clicks = std::mem::take(&mut self.hand_input.clicks);
            // keyAttack.isDown(); playing implies the grabbed mouse here
            // (scripts under --control hold buttons without grabbing it).
            let mut down = self.left;
            let ticks = self.hand_input.clicks.destroying.ticks;
            // Minecraft.hitResult is picked once per tick, before the number
            // keys: a creative break does not move the use that follows it
            // past the broken block.
            self.pick_tick_targets();
            // A native mod may inspect or replace this tick's click input
            // (delays, queued clicks, held attack button) before it is consumed;
            // held use repeats are handled in phase 2 (`held_repeat = true`)
            // in `Game::tick`.
            let vanilla = mod_api::ClickInput {
                miss_time: clicks.miss_time,
                right_click_delay: clicks.right_click_delay,
                use_delay: self.use_delay,
                attack_clicks: self.hand_input.attack.count(),
                use_clicks: self.hand_input.use_item.count(),
                attack_down: down,
                use_down: self.right,
            };
            let mut input = None;
            self.native_client_click_input(mod_api::__private::ClientClickInputCall {
                held_repeat: false,
                vanilla,
                input: &mut input,
            });
            if let Some(input) = input {
                let (miss_time, use_delay, right_click_delay) =
                    crate::game::resolve_click_delays(vanilla, input);
                clicks.miss_time = miss_time;
                self.use_delay = use_delay;
                clicks.right_click_delay = right_click_delay;
                self.hand_input.replace_counts(vanilla, input);
                down = input.attack_down;
            }
            let attack_clicks = self.hand_input.attack.take_tick();
            let use_clicks = self.hand_input.use_item.take_tick();
            let mut world = GameHands {
                game: self,
                error: None,
            };
            clicks.tick(&mut world, attack_clicks, 0, down, false);
            let error = world.error.take();
            self.hand_input.clicks = clicks;
            if let Some(e) = error {
                self.release_tick_targets();
                return Err(e);
            }
            // Use clicks follow the attack clicks within the tick, against
            // the block the attack may just have broken.
            if !self.right {
                self.legacy_block_suppressed = None;
            }
            let mut used = Ok(());
            for _ in 0..use_clicks {
                if self.using.is_some() {
                    break;
                }
                used = self.use_with_hand();
                self.use_delay = 4;
                if used.is_err() {
                    break;
                }
            }
            self.release_tick_targets();
            used?;
            // A tick of breaking: the hit sound every fourth tick and the
            // cracking particles.
            let d = &self.hand_input.clicks.destroying;
            if d.active && d.ticks > ticks {
                let (pos, first) = (d.pos, (d.ticks as u32 - 1).is_multiple_of(4));
                let state = self.world.block(pos[0], pos[1], pos[2]);
                if first {
                    let face = horizon_core::geometry::Direction::ALL[d.face as usize].normal();
                    self.play_mining_hit_sound(state, pos, face, false);
                }
                if let Some(hit) = self.pick() {
                    self.crack_particle(pos, hit.face, state);
                }
            }
        } else {
            // Minecraft.tick: a screen keeps the attack from starting, and
            // opening it released the keys (`KeyMapping.releaseAll`).
            self.hand_input.release_all();
        }
        let d = &self.hand_input.clicks.destroying;
        self.mining = d.active.then_some(Mining {
            pos: d.pos,
            progress: d.progress,
            per_tick: 0.0,
            ticks: d.ticks as u32,
        });
        if let Some(mining) = &self.mining {
            let pos = mining.pos;
            let progress = mining.progress;
            let state = self.world.block(pos[0], pos[1], pos[2]);
            self.tutorial_destroy(state, progress);
        }
        Ok(())
    }
    /// Whether the player's tool harvests the block `state` at `pos`, once vanilla's rule
    /// answered `harvest`: the block's parts (`can_harvest_block`, NeoForge's
    /// `IBlockExtension.canHarvestBlock`) answer first, then the global `player_harvest_check`
    /// (`PlayerEvent.HarvestCheck`) hears the result.
    pub(in crate::game) fn mod_harvest_check(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
        harvest: &mut bool,
    ) {
        let _guard = DestroyProgressHookGuard::enter();
        let player = self.own_entity_id() as u32;
        self.native_can_harvest_block(player, pos, state, harvest);
        if mod_api::__private::listened(mod_api::HookId::PlayerHarvestCheck) {
            self.native_player_harvest_check(player, pos, state.0, harvest);
        }
    }
    /// Whether this thread is currently inside `can_harvest_block`, `player_harvest_check`, or
    /// `player_break_speed`, so `PlayerRef::destroy_progress` refuses to re-enter them.
    pub(in crate::game) fn in_destroy_progress_hook() -> bool {
        DESTROY_PROGRESS_HOOK_DEPTH.with(|depth| depth.get() > 0)
    }
    /// `BlockBehaviour.getDestroyProgress` with `Player.getDestroySpeed`, whose
    /// end asks the mods' `native_player_break_speed`. Every dig's progress comes from
    /// here: single player's, a host's for each guest, a remote client's own. A block's
    /// part may answer first (`native_destroy_progress`), as a block overriding
    /// `getDestroyProgress` replaces the whole rule; it is told vanilla's answer, the
    /// override's `super.getDestroyProgress(...)`.
    pub(super) fn destroy_progress(&mut self, pos: [i32; 3]) -> f32 {
        self.destroy_progress_parts(pos).0
    }
    /// The part's answer alone, when it answers: `tick_mining` must tell an answered
    /// dig on an unbreakable block (the answer replaces the whole rule, hardness
    /// included) from an unanswered one, whose ticks it still counts without a swing.
    /// A state with no `destroy_progress` part answers nothing here and vanilla's
    /// rule is not worked out, so no hook fires for it on this path.
    pub(super) fn destroy_progress_answered(&mut self, pos: [i32; 3]) -> Option<f32> {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !crate::game::api_values::block_state::block_listens(
            mod_api::HookId::DestroyProgress,
            state,
        ) {
            return None;
        }
        let (progress, answered) = self.destroy_progress_parts(pos);
        answered.then_some(progress)
    }
    /// `destroy_progress` as (progress, whether a block part answered it): an answered
    /// `0.0` differs from vanilla's unanswered `0.0` only in this flag.
    fn destroy_progress_parts(&mut self, pos: [i32; 3]) -> (f32, bool) {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !crate::game::api_values::block_state::block_listens(
            mod_api::HookId::DestroyProgress,
            state,
        ) {
            return (self.vanilla_destroy_progress(pos, state), false);
        }
        let mut answered = None;
        let player = self.own_entity_id() as u32;
        // The part scales the real block's progress. Declining the override
        // leaves the guest digging the block shown by the adapter.
        let (vanilla, baseline) = if let Some(shown) = self.shown_mining_state(state) {
            self.mining_progress(pos, state, shown)
        } else {
            let rate = self.vanilla_destroy_progress(pos, state);
            (rate, rate)
        };
        self.native_destroy_progress(player, pos, state, baseline, &mut answered);
        match answered {
            Some(progress) if progress.is_finite() => (progress.max(0.0), true),
            Some(_) => (0.0, true),
            None => (vanilla, false),
        }
    }
    /// `BlockBehaviour.getDestroyProgress`'s own rule, before any block part.
    /// Only a substituted block with a listening part asks mining_progress
    /// directly for both the displayed rate and the real block's baseline.
    fn vanilla_destroy_progress(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
    ) -> f32 {
        let shown = self.shown_mining_state(state);
        // An older client sends only START when the displayed block breaks
        // instantly. Use its hardness and tool rules throughout the dig, but
        // keep the real state for hooks and the eventual break.
        self.mining_progress(pos, state, shown.unwrap_or(state)).0
    }

    fn shown_mining_state(
        &self,
        state: horizon_world::registry::BlockStateId,
    ) -> Option<horizon_world::registry::BlockStateId> {
        self.lan_acting
            .and_then(|conn| {
                let guest = self.lan.as_ref()?.hub.guest(conn)?;
                guest.sender.client_release()
            })
            .and_then(|version| shown_instead(version, state))
    }

    /// `BlockBehaviour.getDestroyProgress`'s own rule (before any block part) for a supplied
    /// `state` at `pos`, using the acting player's selected hotbar slot (never the offhand),
    /// efficiency, effects, mining modifiers, and harvest / break-speed hooks.
    pub(in crate::game) fn destroy_progress_for_state(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
    ) -> f32 {
        self.mining_progress(pos, state, state).0
    }

    fn mining_progress(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
        shown: horizon_world::registry::BlockStateId,
    ) -> (f32, f32) {
        use horizon_items::mining::{destroy_progress, destroy_speed};
        let facts = self.res.facts().get(state);
        let hardness = facts.hardness;
        let shown_hardness = self.res.facts().get(shown).hardness;
        if hardness == -1.0 || shown_hardness == -1.0 {
            return (0.0, 0.0);
        }
        let selected = self.stack_in(self.selected);
        let original =
            !facts.requires_tool || self.items().correct_for_drops(selected, &facts.name);
        let mut harvest = original;
        self.mod_harvest_check(pos, state, &mut harvest);
        let block_break_speed = self.block_break_speed();
        let selected = self.stack_in(self.selected);
        let tool_speed = self
            .items()
            .mining_speed(selected, &self.res.facts().get(state).name);
        let visible = self.res.facts().get(shown);
        let shown_harvest = if state != shown && harvest == original {
            !visible.requires_tool || self.items().correct_for_drops(selected, &visible.name)
        } else {
            harvest
        };
        let shown_tool = if state == shown {
            tool_speed
        } else {
            self.items().mining_speed(selected, &visible.name)
        };
        let player = horizon_items::mining::DestroySpeedModifiers {
            // Vanilla reads the attribute (recomputing a dirty one) only then.
            mining_efficiency: if tool_speed > 1.0 || shown_tool > 1.0 {
                self.mining_efficiency()
            } else {
                0.0
            },
            haste: self.potions.effects.haste_mining_factor(),
            mining_fatigue: self.potions.effects.mining_fatigue_scale(),
            block_break_speed,
            submerged_mining_speed: self
                .mining_eyes_in_water()
                .then(|| self.submerged_mining_speed()),
            on_ground: self.player.as_ref().is_none_or(|p| p.ground.on_ground),
        };
        let original_speed = destroy_speed(tool_speed, &player);
        let mut speed = original_speed;
        let mut canceled = false;
        if mod_api::__private::listened(mod_api::HookId::PlayerBreakSpeed) {
            let _guard = DestroyProgressHookGuard::enter();
            self.native_player_break_speed(
                self.own_entity_id() as u32,
                pos,
                state.0,
                speed,
                &mut speed,
                &mut canceled,
            );
        }
        if canceled {
            return (0.0, 0.0);
        }
        let real = destroy_progress(hardness, harvest, speed);
        if state == shown {
            return (real, real);
        }
        // A mod's override applies to both rates. Otherwise each block keeps
        // its own tool speed and harvest requirement.
        let shown_speed = if speed == original_speed {
            destroy_speed(shown_tool, &player)
        } else {
            speed
        };
        (
            destroy_progress(shown_hardness, shown_harvest, shown_speed),
            real,
        )
    }
    /// `EntityFluidInteraction`: compare the eyes with the camera fluid surface.
    fn mining_eyes_in_water(&self) -> bool {
        use horizon_client::blocks::Fluid;
        let Some(eye) = self.eye_position() else {
            return false;
        };
        let [x, y, z] = eye.map(|v| v.floor() as i32);
        let facts = self.res.facts();
        let inside = |y| {
            let fluid = facts.get(self.world.block(x, y, z));
            if fluid.fluid != Fluid::Water {
                return false;
            }
            let above = facts.get(self.world.block(x, y + 1, z));
            let source = fluid.fluid_level == 8 && !fluid.fluid_falling;
            let height = if above.fluid == fluid.fluid || (source && above.sturdy_full & 1 != 0) {
                1.0
            } else {
                f64::from(f32::from(fluid.fluid_level) / 9.0)
            };
            eye[1] <= f64::from(y) + height
        };
        // The scan also includes a capped source below eyes exactly on a cell boundary.
        inside(y) || (eye[1] == f64::from(y) && inside(y - 1))
    }
    /// The main-hand stack a break begins with (`destroyingItem`).
    pub(super) fn main_hand_key(&self) -> Option<ItemStack> {
        self.held().cloned()
    }
    /// `MultiPlayerGameMode.sameDestroyTarget`'s item half for the stack
    /// `began` a break began with: `ItemStack.isSameItemSameComponents` with
    /// the main hand now (a replacement stack's damage matters, its count
    /// does not). The item's parts may overturn the comparison
    /// (`IItemExtension.shouldCauseBlockBreakReset`).
    pub(super) fn same_destroying_item(&self, began: &Option<ItemStack>) -> bool {
        let held = self.held();
        let same = match (began, held) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_item_same_components(b),
            _ => false,
        };
        let Some(began) = began else {
            return same;
        };
        if !mod_api::__private::item_listens(
            mod_api::HookId::ShouldCauseBlockBreakReset,
            &began.item,
        ) {
            return same;
        }
        let mut reset = !same;
        self.native_should_cause_block_break_reset(began, held, &mut reset);
        !reset
    }
    /// Whether an attack would hit an entity rather than the block behind
    /// it: the crosshair's `EntityHitResult`.
    pub(super) fn entity_targeted(&self) -> bool {
        if let Some(entity) = self.targeting().entity {
            return self.targeting_entity_hit(entity).is_some();
        }
        // An entity out of entity reach but in front of the block hides it too
        // (`GameRenderer.pick`'s ray runs to the block hit at the larger range).
        let far = self
            .block_interaction_range()
            .max(self.entity_interaction_range());
        let before = |d: Option<f64>| d.is_some_and(|d| self.before_block(d));
        self.crosshair_entity(true).is_some()
            // The local world's dragon (`dragon_hit`) is not among the server's entities.
            || before(self.dragon_hit().map(|h| h.1))
            || before(self.primed_tnt_hit(far).map(|(_, d)| d))
            || before(self.falling_block_hit(far).map(|(_, d)| d))
            || before(self.mob_hit_within(far).map(|h| h.1))
    }
    /// `LocalPlayer.isHandsBusy`: paddling a boat this player controls
    /// (`getControlledVehicle`: its first passenger, on a server's client).
    pub(super) fn hands_busy(&self) -> bool {
        self.riding
            .is_some_and(|id| self.controls_boat(id) && self.boats.iter().any(|b| b.id == id))
            && [
                winit::keyboard::KeyCode::KeyW,
                winit::keyboard::KeyCode::KeyS,
                winit::keyboard::KeyCode::KeyA,
                winit::keyboard::KeyCode::KeyD,
            ]
            .iter()
            .any(|k| self.movement_key_held(*k))
    }
    /// `MultiPlayerGameMode.startUseItem`'s bookkeeping around the game's
    /// use: nothing starts while a block is being broken or the hands are
    /// busy, and `LocalPlayer.itemUsed` drops the hand after a use that
    /// swung and spent (or, with infinite materials, kept) the item, or that
    /// started using it.
    pub(super) fn use_with_hand(&mut self) -> Result<()> {
        if self.hand_input.clicks.destroying.active || self.hands_busy() {
            return Ok(());
        }
        let before = [self.stack_in(self.selected).cloned(), self.offhand.clone()];
        let swings = self.swings_asked;
        let using = self.using.is_some();
        let Some(hand) = self.use_item()? else {
            return Ok(());
        };
        if !self.is_using_offhand_shield() {
            self.suppress_legacy_block();
        }
        let (before, after) = match hand {
            Hand::Main => (&before[0], self.stack_in(self.selected).cloned()),
            Hand::Off => (&before[1], self.offhand.clone()),
        };
        let swung = self.swings_asked != swings;
        let spent = match (before, &after) {
            (Some(a), Some(b)) => a.count != b.count || a.item != b.item || self.creative,
            _ => false,
        };
        if (swung && spent) || (!using && self.using.is_some() && after.is_some()) {
            self.heights.item_used(hand);
        }
        Ok(())
    }
    /// `LocalPlayer.tick`: the swing (`LivingEntity.baseTick`), the attack
    /// strength and item swap tickers (`Player.tick`), then
    /// `FirstPersonHandsAndItems.tick`.
    pub(super) fn tick_hand(&mut self) {
        // LocalPlayer.applyInput: while the view is the player's own
        // (`isControlledCamera`) the hands ease toward it; the branch for a
        // server-attached camera skips the ease.
        if self.player.is_some() && self.controls_camera() {
            self.sway.tick_wrapped(self.pitch, self.yaw);
        }
        self.swing.tick();
        self.drawn_swing.tick();
        self.sync_swing_mirror();
        if self
            .legacy_block_suppressed
            .is_some_and(|slot| slot != self.selected)
        {
            self.legacy_block_suppressed = None;
        }
        let main = self.inventory[self.selected].clone();
        // Player.tick: a different item resets the attack strength; any change
        // of the stack (`!ItemStack.matches`, e.g. another Efficiency level on
        // the same tool) is what detectEquipmentUpdates gives the player its
        // modifiers for.
        let held = main.as_ref().map(|s| HeldStack {
            item: s.item.to_string(),
            rest: format!("{} {} {:?}", s.count, s.damage, s.extra),
        });
        let changed = self.hand_strength.main_hand_changed(&held);
        if self.hand_strength.tick(held) {
            self.attack_ticks = 0;
        }
        if changed {
            self.apply_equipment();
        }
        self.attack_item = main.as_ref().map(|s| s.item.clone());
        self.attack_item_broken = main.as_ref().is_some_and(|s| self.stack_broken(s));
        let next = [(self.selected, main), (OFFHAND, self.offhand.clone())];
        let mut changed = [false; 2];
        for h in 0..2 {
            let replaced = self.hands_replaced[h];
            let mut same = shows_held_stack(&self.visible_hands[h], &next[h], replaced);
            // `shouldInstantlyReplaceVisibleItem`'s other half: a held stack
            // whose model plays no swap animation is shown at once.
            if !same
                && next[h].1.as_ref().is_some_and(|s| {
                    !self
                        .pack
                        .item_renderer
                        .models
                        .hand_animation_on_swap(&horizon_client::item_render::stack_view(s))
                })
            {
                same = true;
            }
            self.reequip_part(h, &next[h], &mut same);
            if same {
                self.visible_hands[h] = next[h].clone();
                self.hands_replaced[h] = false;
            }
            changed[h] = !same;
        }
        let speed = self.main_hand_attack_speed();
        let replace = self.heights.tick_with(
            self.hands_busy(),
            self.hand_strength.swap_scale(1.0, speed),
            changed,
            self.pvp_legacy_look(),
        );
        for h in 0..2 {
            if replace[h] {
                self.visible_hands[h] = next[h].clone();
                self.hands_replaced[h] = false;
            }
        }
    }

    /// `IItemExtension.shouldCauseReequipAnimation` for hand `h` (0 main, 1
    /// off), asked while the stack it shows differs from `held` by slot or
    /// by value and `held` isn't empty: `same` (shown at once) is vanilla's
    /// answer, and the parts of the held item may turn it either way.
    fn reequip_part(&self, h: usize, held: &(usize, Option<ItemStack>), same: &mut bool) {
        let Some(stack) = &held.1 else {
            return;
        };
        let visible = &self.visible_hands[h];
        if visible.0 == held.0 && visible.1.as_ref() == Some(stack) {
            return;
        }
        let hand = if h == 0 { Hand::Main } else { Hand::Off };
        let slot = if h == 0 { "mainhand" } else { "offhand" };
        let slot_changed = h == 0 && visible.0 != held.0;
        let mut reequip = !*same;
        if mod_api::__private::item_listens(
            mod_api::HookId::ShouldCauseReequipAnimation,
            &stack.item,
        ) {
            self.native_should_cause_reequip_animation(
                stack,
                visible.1.as_ref(),
                hand,
                slot_changed,
                &mut reequip,
            );
        }
        self.native_should_cause_reequip_animation_in_slot(
            stack,
            visible.1.as_ref(),
            hand,
            slot,
            slot_changed,
            &mut reequip,
        );
        *same = !reequip;
    }

    /// A replay owns its held-item and equip animation state. Reset it when a
    /// standalone replay closes so a later world cannot inherit lowered hands
    /// or the replay player's visible stacks.
    pub(super) fn reset_studio_hand_state(&mut self) {
        let main = self.inventory.get(self.selected).cloned().flatten();
        self.visible_hands = [(self.selected, main), (OFFHAND, self.offhand.clone())];
        self.hands_replaced = [false; 2];
        self.heights = horizon_client::first_person::HandHeights {
            main: 1.0,
            old_main: 1.0,
            off: 1.0,
            old_off: 1.0,
        };
        self.swing = Default::default();
        self.drawn_swing = Default::default();
        self.sway = Default::default();
    }

    /// `LocalPlayer.raycastHitResult` with a server camera. The active stack
    /// belongs to the player, but the pick starts at the camera entity.
    fn camera_range_hit(&self, id: u32, range: &serde_json::Value) -> Option<Vec3> {
        use super::entity::EntityHandle;

        let (eye, look) = self.aim()?;
        let remote = self.remote.as_ref()?;
        let player = remote.player_uuid(id);
        let creative = player.is_some_and(|uuid| remote.player_is_creative(uuid));
        let reach = attack_reach_for_actor(range, player.is_some(), creative);
        let movement = self.camera_pick_movement(id);
        let (eye, look) = (v3(eye), v3(look));
        // Use entity ids as keys so a nearer non-living object also wins.
        let mut boxes: Vec<_> = self
            .pickable_mobs()
            .map(|(_, m)| (m.id as usize, m.bounds()))
            .collect();
        self.camera_object_boxes(&mut boxes);
        let (target, point) = match self.attack_range_pick_from(&boxes, eye, look, movement, reach)
        {
            Some(pick) => {
                let (key, at) = pick?;
                (key as u32, at)
            }
            None => {
                // A cached tick mob can still be on the local player's ray.
                let hit = self.crosshair_entity_with_mob(true, || {
                    self.mob_hit_within(self.entity_interaction_range())
                })?;
                (hit.id as u32, eye.add_vector(look.scale(hit.distance)))
            }
        };
        let alive = match self.native_walk_entity(target)? {
            EntityHandle::Mob(i) => self.mobs[i].alive(),
            EntityHandle::ArmorStand(i) => self.armor_stands[i].health > 0.0,
            _ => false,
        };
        alive.then_some(point)
    }

    /// `Minecraft.crosshairPickEntity` when it is a `LivingEntity`: whether
    /// it is alive (the nearest entity under the crosshair, before any block).
    pub(super) fn crosshair_living(&self) -> Option<bool> {
        let range = self.active_attack_range();
        if let Some(id) = self.remote_camera_id()
            && let Some(range) = &range
        {
            // Hud.extractCrosshair measures the selected point from the local
            // player. Occlusion is still measured from the camera.
            let point = self.camera_range_hit(id, range)?;
            let local = v3(self.eye_position()?).distance_squared(point).sqrt();
            return attack_range_contains(range, local, self.creative).then_some(true);
        }
        let nearest = |hits: &[Option<f64>]| hits.iter().flatten().copied().reduce(f64::min);
        let other = nearest(&[
            self.painting_hit().map(|h| h.1),
            self.frame_hit().map(|h| h.1),
            self.boat_hit().map(|h| h.1),
            self.cart_hit().map(|h| h.1),
            self.dragon_hit().map(|h| h.1),
            self.primed_tnt_hit(self.entity_interaction_range())
                .map(|(_, d)| d),
            self.falling_block_hit(self.entity_interaction_range())
                .map(|(_, d)| d),
        ]);
        let ranged = (range.as_ref()).filter(|_| self.crosshair_answer.get().is_none());
        let spear = ranged.and_then(|r| {
            let eye = self.eye_position()?;
            let look = super::view_vector(self.yaw, self.pitch);
            let reach = attack_reach(r, self.creative);
            let boxes = self.hittable_mob_boxes();
            let clip = |from: Vec3, to: Vec3| {
                let length = from.distance_squared(to).sqrt();
                let d = to.subtract(from).scale(1.0 / length);
                (length > 0.0)
                    .then(|| {
                        self.clip_crosshair_ray([from.x, from.y, from.z], [d.x, d.y, d.z], length)
                    })
                    .flatten()
                    .map(|hit| Vec3::new(hit.point[0], hit.point[1], hit.point[2]))
            };
            let movement = self.known_player_movement();
            reach_pick(&boxes, v3(eye), v3(look), movement, reach, clip)
        });
        let living = match spear {
            Some(distance) => distance,
            None => nearest(&[
                self.mob_hit().map(|h| h.1),
                self.armor_stand_hit().map(|h| h.1),
            ])?,
        };
        if !crosshair_living_visible(living, self.block_distance(), other) {
            return None;
        }
        // Hud.extractCrosshair: with an attack range, the hit must be in it.
        if let Some(range) = &range
            && !attack_range_contains(range, living, self.creative)
        {
            return None;
        }
        // Only alive mobs are hit, so a picked living entity is alive.
        Some(true)
    }

    /// Host-API forwarding for `ClientViewClientHost::crosshair_living`.
    /// Outside a logged-in client world it is `false`.
    pub(in crate::game) fn native_crosshair_living(&self) -> bool {
        if !self.native_window() || self.title.is_some() || self.player.is_none() {
            return false;
        }
        self.crosshair_living() == Some(true)
    }
    /// `Hud.canRenderCrosshairForSpectator` for the nearest hit in reach: an
    /// entity that is a `MenuProvider` (a chest or hopper minecart, a chest
    /// boat), or a block whose `showAsInteractableInSpectatorMode` holds.
    pub(super) fn spectator_crosshair(&self) -> bool {
        let cart = self.cart_hit().map(|(i, d)| {
            let kind = &self.carts[i].kind;
            (d, matches!(kind, CartKind::Chest | CartKind::Hopper))
        });
        let boat = self.boat_hit().map(|(i, d)| (d, self.boats[i].chest));
        let others = [
            self.mob_hit().map(|h| h.1),
            self.armor_stand_hit().map(|h| h.1),
            self.cushion_hit().map(|h| h.1),
            self.painting_hit().map(|h| h.1),
            self.frame_hit().map(|h| h.1),
            self.dragon_hit().map(|h| h.1),
            // A nearer TNT or falling block outside the entity reach becomes a miss
            // after `LocalPlayer.pick` filters it, hiding a block menu behind it too.
            self.primed_tnt_hit(
                self.block_interaction_range()
                    .max(self.entity_interaction_range()),
            )
            .map(|(_, d)| d),
            self.falling_block_hit(
                self.block_interaction_range()
                    .max(self.entity_interaction_range()),
            )
            .map(|(_, d)| d),
        ];
        let nearest = cart
            .into_iter()
            .chain(boat)
            .chain(others.into_iter().flatten().map(|d| (d, false)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((distance, menu)) = nearest
            && self.before_block(distance)
        {
            return menu;
        }
        self.pick()
            .is_some_and(|hit| self.block_interactable_for_spectator(&hit))
    }
    /// `BlockBehaviour.showAsInteractableInSpectatorMode`: a block with a menu, or a portal.
    fn block_interactable_for_spectator(&self, hit: &super::Hit) -> bool {
        let block = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        matches!(
            &*self.res.facts().get(block).name,
            "minecraft:nether_portal" | "minecraft:end_portal" | "minecraft:end_gateway"
        ) || self.block_opens_menu(hit)
    }
    /// `GameRenderer.shouldRenderBlockOutline` for the aimed block: a spectator gets an
    /// outline only over a block that shows as interactable in spectator mode (a menu
    /// block or a portal); anyone else over a block they may build at, or act on with
    /// the adventure `can_break`/`can_place_on` predicates.
    pub(super) fn block_outline_allowed(&self, hit: &super::Hit) -> bool {
        if self.spectator() {
            self.block_interactable_for_spectator(hit)
        } else {
            self.may_build()
                || !self.block_action_restricted(hit.pos)
                || self.can_place_on_in_adventure(hit.pos)
        }
    }
    /// A lectern with no book (`LecternBlock.useWithoutItem` consumes the click and does nothing).
    pub(super) fn block_is_empty_lectern(&self, hit: &super::Hit) -> bool {
        self.block_is_empty_lectern_at(hit.pos)
    }
    fn block_is_empty_lectern_at(&self, pos: [i32; 3]) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        &*self.res.facts().get(state).name == "minecraft:lectern"
            && self
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("has_book"))
                .is_none_or(|v| v != "true")
    }
    /// `BlockState.getMenuProvider`: the block's use opens a screen.
    pub(super) fn block_opens_menu(&self, hit: &super::Hit) -> bool {
        self.block_opens_menu_at(hit.pos)
    }
    /// `BlockState.getMenuProvider` at `pos`, for a caller that has the
    /// block but no hit (a spectator's click names its block).
    pub(super) fn block_opens_menu_at(&self, pos: [i32; 3]) -> bool {
        if self.block_is_empty_lectern_at(pos) {
            return false;
        }
        let id = &*self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name;
        let name = id.trim_start_matches("minecraft:");
        match name {
            // BlockBehaviour.getMenuProvider.
            "crafting_table" | "enchanting_table" | "anvil" | "chipped_anvil" | "damaged_anvil"
            | "stonecutter" | "loom" | "cartography_table" | "grindstone" | "smithing_table"
            | "barrel" | "furnace" | "blast_furnace" | "smoker" | "brewing_stand" | "hopper"
            | "dispenser" | "dropper" | "crafter" | "lectern" | "beacon" => true,
            // ChestBlock.getMenuProvider: none while a redstone conductor
            // sits on top of either half (a sitting cat aside). Copper
            // chests are `ChestBlock`s too.
            _ if horizon_client::containers::is_chest_block(id) => {
                let key = (pos[0], pos[1], pos[2]);
                let blocked = |p: (i32, i32, i32)| {
                    let above = self.world.block(p.0, p.1 + 1, p.2);
                    self.res.behaviours().facts(above).flags
                        & horizon_world::level::data::state_flags::CONDUCTOR
                        != 0
                };
                !blocked(key) && self.chest_other_half(key).is_none_or(|o| !blocked(o))
            }
            // A templated barrel, hopper, furnace and kin: stock container
            // behaviour from its declared vanilla template.
            _ if horizon_client::containers::default_name_key(id).is_some() => true,
            // A content block declaring a mod menu opens it on use, whatever
            // its template: `BaseEntityBlock.useWithoutItem` opens the
            // container's menu for any block that has one.
            _ => {
                self.mod_menu_at((pos[0], pos[1], pos[2])).is_some()
                    || horizon_client::containers::is_shulker_block(id)
            }
        }
    }
    /// `Attributes.ATTACK_SPEED` with the main-hand item's modifier and the
    /// Haste and Mining Fatigue modifiers (`ADD_MULTIPLIED_TOTAL`), clamped to
    /// the attribute's range.
    pub(super) fn main_hand_attack_speed(&self) -> f64 {
        if let Some(speed) = self.player.as_ref().and_then(|p| {
            p.attributes
                .computed_value_of("minecraft:attack_speed")
                .ok()
        }) && (self.remote.is_some()
            || self.equipment_modifiers_applied
            || !self.applied_modifiers.is_empty()
            || !self.potions.applied.is_empty())
        {
            // The computed value is already inside the attribute's bounds.
            return speed;
        }
        // The base comes from the player's attribute map so `/attribute ... base set` applies.
        let base = self
            .player
            .as_ref()
            .and_then(|player| {
                player
                    .attributes
                    .computed_value_of("minecraft:attack_speed")
                    .ok()
            })
            .unwrap_or(horizon_client::attack_strength::BASE_ATTACK_SPEED);
        let value = base
            + self
                .attack_item_info()
                .map_or(0.0, |i| f64::from(i.attack_speed));
        let value = self
            .potions
            .effects
            .modifiers()
            .into_iter()
            .filter(|m| m.0 == "minecraft:attack_speed")
            .fold(value, |v, m| v * (1.0 + m.2));
        self.sanitize_attack_speed(value)
    }
    /// `Attributes.ATTACK_SPEED`'s sanitizer, from the attribute catalog: the
    /// attack speed a value computed outside the attribute map takes.
    pub(in crate::game) fn sanitize_attack_speed(&self, value: f64) -> f64 {
        self.motion
            .attributes
            .definition("minecraft:attack_speed")
            .map_or(value, |definition| definition.sanitize(value))
    }
    /// The item whose attack damage and speed modifiers the player has (`attack_item`).
    pub(super) fn attack_item_info(&self) -> Option<&horizon_client::items::ItemInfo> {
        self.items().get(self.attack_item.as_deref()?)
    }

    /// `Player.attack`: the attack damage attribute, with the held weapon's
    /// and the effects' modifiers on it.
    pub(super) fn attack_damage(&mut self) -> f32 {
        self.player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:attack_damage").ok())
            .unwrap_or(1.0) as f32
    }

    /// `evaluateWhichHandsToRender`: which of the main and off hand show.
    pub(super) fn hands_to_render(&self) -> [bool; 2] {
        let held = |slot| {
            self.stack_in(slot)
                .map(|s: &ItemStack| (&*s.item, s.data().is_some_and(|d| !d.charged.is_empty())))
        };
        let using = self.used_hand().zip(
            self.using
                .and_then(|(slot, _)| self.stack_in(slot))
                .map(|s| &*s.item),
        );
        horizon_client::first_person::hands_to_render(
            [held(self.selected), held(super::shield::OFFHAND_SLOT)],
            using,
        )
    }
    /// The visible main- and off-hand items.
    pub(super) fn visible_hand_items(&self) -> [Option<ItemStack>; 2] {
        [
            self.visible_hands[0].1.clone(),
            self.visible_hands[1].1.clone(),
        ]
    }
}

/// The game as `first_person`'s world: the crosshair, breaking and attacking.
struct GameHands<'g, 'a> {
    game: &'g mut Game<'a>,
    error: Option<Box<dyn std::error::Error>>,
}
impl GameHands<'_, '_> {
    fn keep(&mut self, r: Result<()>) {
        if let Err(e) = r
            && self.error.is_none()
        {
            self.error = Some(e);
        }
    }
}
impl HandWorld for GameHands<'_, '_> {
    type Held = Option<ItemStack>;
    fn hit(&mut self) -> Hit {
        if self.game.entity_targeted() {
            return Hit::Entity;
        }
        match self.game.pick() {
            Some(h) => Hit::Block {
                pos: h.pos,
                face: match h.face {
                    [0, -1, 0] => 0,
                    [0, 1, 0] => 1,
                    [0, 0, -1] => 2,
                    [0, 0, 1] => 3,
                    [-1, 0, 0] => 4,
                    _ => 5,
                },
            },
            None => Hit::Miss,
        }
    }
    fn is_air(&mut self, pos: [i32; 3]) -> bool {
        let state = self.game.world.block(pos[0], pos[1], pos[2]);
        self.game.res.facts().get(state).name.ends_with("air")
    }
    fn creative(&self) -> bool {
        self.game.creative
    }
    fn spectator(&self) -> bool {
        self.game.spectator()
    }
    fn instabuild(&self) -> bool {
        self.game.instabuild()
    }
    fn hands_busy(&self) -> bool {
        self.game.hands_busy()
    }
    fn using_item(&self) -> bool {
        self.game.using.is_some()
    }
    fn item_enabled(&mut self, _: Hand) -> bool {
        true
    }
    fn held_empty(&mut self, hand: Hand) -> bool {
        match hand {
            Hand::Main => self.game.held().is_none(),
            Hand::Off => self.game.offhand.is_none(),
        }
    }
    fn held_count(&mut self, hand: Hand) -> i32 {
        let stack = match hand {
            Hand::Main => self.game.held(),
            Hand::Off => self.game.offhand.as_ref(),
        };
        stack.map_or(0, |s| s.count as i32)
    }
    fn infinite_materials(&self) -> bool {
        self.game.creative
    }
    fn cannot_attack(&mut self) -> bool {
        let ticker = self.game.hand_strength.ticker;
        self.game.cannot_attack_with_item(ticker, 0)
    }
    fn piercing_weapon(&mut self) -> bool {
        // `getItemInHand(MAIN_HAND).has(PIERCING_WEAPON)`: the held stack's
        // component, its item's defaults included — a spear that lost the
        // component (or another stack that gained it) through /item takes
        // the other path, as vanilla re-reads it.
        self.game.holds_piercing_weapon()
    }
    fn attack_animation(&mut self) -> SwingAnimation {
        self.game.attack_animation()
    }
    fn interact_animation(&mut self, _: Hand) -> SwingAnimation {
        SwingAnimation::DEFAULT
    }
    fn piercing_attack(&mut self, _: SwingAnimation) {
        // The server's part (`PiercingWeapon.attack`), then the client's:
        // the sound `MultiPlayerGameMode.piercingAttack` plays.
        if let Some(sound) = self.game.jab() {
            self.game.play_at_feet(sound);
        }
        self.game.hand_strength.reset_attack();
    }
    fn attack_entity(&mut self) -> bool {
        self.game.attack()
    }
    fn block_action_restricted(&mut self, pos: [i32; 3]) -> bool {
        self.game.block_action_restricted(pos)
    }
    fn within_border(&mut self, _: [i32; 3]) -> bool {
        true
    }
    fn attack_block(&mut self, pos: [i32; 3]) {
        // RedStoneOreBlock.interact: the dust comes whether or not the ore was lit.
        self.game.redstone_ore_particles(pos);
        let result = self.game.attack_block(pos);
        self.keep(result);
    }
    fn destroy_progress(&mut self, pos: [i32; 3]) -> f32 {
        self.game.destroy_progress(pos)
    }
    fn destroy_block(&mut self, pos: [i32; 3]) -> bool {
        if self.is_air(pos) {
            return false;
        }
        // Item.canDestroyBlock: swords, tridents and maces cannot break
        // blocks in creative.
        let held = self.game.held().map(|s| s.item.to_string());
        if self.game.creative
            && held.is_some_and(|i| {
                i.ends_with("_sword") || i == "minecraft:trident" || i == "minecraft:mace"
            })
        {
            return false;
        }
        let state = self.game.world.block(pos[0], pos[1], pos[2]);
        self.game.tutorial_destroy(state, 1.0);
        let r = self.game.break_block(pos);
        self.keep(r);
        true
    }
    fn main_hand_key(&mut self) -> Option<ItemStack> {
        self.game.main_hand_key()
    }
    fn same_destroying_item(&mut self, began: &Option<ItemStack>) -> bool {
        self.game.same_destroying_item(began)
    }
    fn destroy_stage(&mut self, _: [i32; 3], _: Option<i32>) {}
    fn swing(&mut self, hand: Hand, animation: SwingAnimation) {
        self.game.swing_hand(hand, animation);
    }
    fn reset_attack_strength(&mut self) {
        self.game.reset_attack_strength();
    }
    fn entity_within_border(&mut self) -> bool {
        true
    }
    fn use_on_entity(&mut self, _: Hand) -> Option<UseResult> {
        None
    }
    fn use_on_block(&mut self, _: Hand) -> UseResult {
        UseResult::Pass
    }
    fn use_item(&mut self, _: Hand) -> UseResult {
        UseResult::Pass
    }
    fn item_used(&mut self, hand: Hand) {
        self.game.heights.item_used(hand);
    }
    fn release_using(&mut self) {}
}

fn shown_instead(
    version: horizon_protocol::adapter::ServerVersion,
    state: horizon_world::registry::BlockStateId,
) -> Option<horizon_world::registry::BlockStateId> {
    let ids = version.ids()?;
    let id = i32::try_from(state.0).ok()?;
    if ids.block_state.down(id).is_some() {
        return None;
    }
    let old = horizon_protocol::adapter::ids::down_or_substitute(
        ids.block_state,
        ids.substitutes.block_state,
        id,
    )?;
    let shown = ids.block_state.up(old)?;
    Some(horizon_world::registry::BlockStateId(
        shown.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zombie-sized box whose near face is `distance` blocks ahead of an
    /// eye at the origin looking along +z.
    fn mob_ahead(distance: f64) -> Vec<(usize, Aabb)> {
        let min = Vec3::new(-0.3, -1.0, distance);
        vec![(0, Aabb::new(min, min.add_vector(Vec3::new(0.6, 1.95, 0.6))))]
    }

    #[test]
    fn nested_entity_picks_restore_reach_after_return_and_unwind() {
        let crosshair = crate::game::client_targeting::Crosshair::default();
        crosshair.with_reach(4.5, || {
            crosshair.with_reach(6.0, || assert_eq!(crosshair.reach_or(|| 3.0), 6.0));
            assert_eq!(crosshair.reach_or(|| 3.0), 4.5);
            let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crosshair.with_reach(5.0, || panic!("interrupted pick"));
            }));
            assert!(interrupted.is_err());
            assert_eq!(crosshair.reach_or(|| 3.0), 4.5);
        });
        assert_eq!(crosshair.reach_or(|| 3.0), 3.0);
    }

    #[test]
    fn a_spear_picks_a_mob_past_the_plain_reach() {
        // #3209: a mob 4 blocks ahead is out of the plain pick's 3 blocks but
        // within a spear's attack range (min 2, max 4.5, margin 0.125), so the
        // crosshair picks it and the attack indicator shows.
        let spear = serde_json::json!({
            "min_reach": 2.0, "max_reach": 4.5,
            "min_creative_reach": 2.0, "max_creative_reach": 6.5,
            "hitbox_margin": 0.125,
        });
        let (eye, look) = (Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0));
        let boxes = mob_ahead(4.0);
        let reach = attack_reach(&spear, false);
        let pick = reach_pick(&boxes, eye, look, Vec3::ZERO, reach, |_, _| None);
        assert_eq!(pick, Some(4.0));
        assert!(attack_range_contains(&spear, 4.0, false));
        // Past the maximum plus the margin: no pick.
        let far = mob_ahead(4.7);
        assert_eq!(
            reach_pick(&far, eye, look, Vec3::ZERO, reach, |_, _| None),
            None
        );
        // A block nearer than the minimum reach takes the pick.
        let wall = |from: Vec3, _: Vec3| Some(from.add_vector(Vec3::new(0.0, 0.0, 1.0)));
        assert_eq!(reach_pick(&boxes, eye, look, Vec3::ZERO, reach, wall), None);
    }

    #[test]
    fn a_living_hit_behind_a_closer_block_is_not_the_crosshair_target() {
        // A spear's hitbox margin can put its ray hit just past a block's face;
        // the nearer block stays the crosshair target (no full indicator with outline).
        assert!(!crosshair_living_visible(4.1, Some(4.0), None));
        assert!(!crosshair_living_visible(4.0, Some(4.0), None));
        assert!(crosshair_living_visible(3.9, Some(4.0), None));
        assert!(crosshair_living_visible(4.1, None, None));
        // A non-living entity at the same or a nearer distance wins.
        assert!(!crosshair_living_visible(3.9, Some(4.0), Some(3.9)));
        assert!(crosshair_living_visible(3.9, Some(4.0), Some(4.0)));
    }

    #[test]
    fn the_server_takes_attacks_within_vanilla_reach_only() {
        // handleAttack: AttackRange.defaultFor (0 to the entity interaction
        // range, no margin) plus 3, inclusive: 6 in survival, 8 in creative.
        let survival = (0.0, 3.0, 0.0);
        assert!(in_attack_range(6.0, survival, 3.0));
        assert!(!in_attack_range(6.01, survival, 3.0));
        assert!(!in_attack_range(50.0, survival, 3.0));
        let creative = (0.0, 5.0, 0.0);
        assert!(in_attack_range(8.0, creative, 3.0));
        assert!(!in_attack_range(8.01, creative, 3.0));
        // A spear's own range, with its margin, from the server's side too.
        let spear = serde_json::json!({"min_reach": 2.0, "max_reach": 4.5, "hitbox_margin": 0.125});
        let reach = attack_reach(&spear, false);
        assert!(in_attack_range(7.625, reach, 3.0));
        assert!(!in_attack_range(7.7, reach, 3.0));
    }

    #[test]
    fn spear_default_reach_and_bounds() {
        // #14092: A spear's default reach matches REACH (min 2.0, max 4.5, creative 6.5, margin 0.125).
        let r = &horizon_client::spear::REACH;
        let spear = serde_json::json!({
            "min_reach": r.min, "max_reach": r.max,
            "min_creative_reach": r.min_creative, "max_creative_reach": r.max_creative,
            "hitbox_margin": r.hitbox_margin,
        });
        let survival = attack_reach(&spear, false);
        assert_eq!(survival, (2.0, 4.5, 0.125));
        let creative = attack_reach(&spear, true);
        assert_eq!(creative, (2.0, 6.5, 0.125));
        // Serverbound handleAttack allows reach plus 3.0 buffer:
        // Survival: 4.5 + 0.125 + 3.0 = 7.625
        assert!(in_attack_range(7.625, survival, 3.0));
        assert!(!in_attack_range(7.626, survival, 3.0));
        // Minimum reach boundary: 2.0 - 0.125 = 1.875
        assert!(attack_range_contains(&spear, 1.875, false));
        assert!(!attack_range_contains(&spear, 1.874, false));
        assert!(attack_range_contains(&spear, 4.625, false));
        assert!(!attack_range_contains(&spear, 4.626, false));
    }

    fn stack(item: &str, count: u32, damage: u32) -> Option<ItemStack> {
        Some(ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count,
            damage,
            extra: None,
        })
    }

    #[test]
    fn a_swapped_in_stack_of_the_same_item_re_equips() {
        // #2866: F swaps 64 torches into the off hand that held 32. The off
        // hand's slot stays, but the server's slot update puts another stack
        // object there; a different count fails matchesIgnoringComponents,
        // so the hand plays the swap animation.
        let visible = (OFFHAND, stack("minecraft:torch", 32, 0));
        let held = (OFFHAND, stack("minecraft:torch", 64, 0));
        assert!(!shows_held_stack(&visible, &held, true));
        // The same stack shrunk in place (a torch placed): no animation.
        assert!(shows_held_stack(&visible, &held, false));
        // An equal stack replaced it: shown at once.
        assert!(shows_held_stack(&visible, &visible.clone(), true));
        // DataComponents.DAMAGE ignores the swap animation: a sword with
        // other damage swapped in shows at once.
        let sword = (OFFHAND, stack("minecraft:iron_sword", 1, 3));
        let mut worn = (OFFHAND, stack("minecraft:iron_sword", 1, 40));
        assert!(shows_held_stack(&sword, &worn, true));
        // Another component (an anvil's repair cost) differs.
        worn.1.as_mut().unwrap().data_mut().repair_cost = 1;
        assert!(!shows_held_stack(&sword, &worn, true));
        // The main hand changing hotbar slot to an equal stack: instant; to
        // a different count: animation.
        let (a, b) = (
            (0, stack("minecraft:torch", 32, 0)),
            (1, stack("minecraft:torch", 32, 0)),
        );
        assert!(shows_held_stack(&a, &b, false));
        let c = (1, stack("minecraft:torch", 5, 0));
        assert!(!shows_held_stack(&a, &c, false));
        assert!(shows_held_stack(&(0, None), &(OFFHAND, None), true));
    }

    /// `Minecraft.startAttack`/`continueAttack`: the guard is the held
    /// stack's `piercing_weapon` component, not the spear item table — a
    /// spear that lost the component attacks normally, and a stick that
    /// gained it through /item takes the piercing path.
    #[test]
    #[ignore = "daily"]
    fn piercing_follows_the_component_not_the_spear_table() {
        use horizon_core::nbt::Tag;
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let piercing = |game: &mut Game<'_>| {
            let mut hands = GameHands { game, error: None };
            hands.piercing_weapon()
        };
        let hold = |game: &mut Game<'_>, stack: ItemStack| {
            game.inventory[game.selected] = Some(stack);
        };
        // A spear carries the component by default.
        hold(&mut game, ItemStack::new("minecraft:iron_spear", 1));
        assert!(piercing(&mut game), "a plain spear pierces");
        // The same spear with the component removed does not.
        let mut removed = ItemStack::new("minecraft:iron_spear", 1);
        removed.data_mut().set_other(
            "!minecraft:piercing_weapon",
            Some(Tag::Compound(Default::default())),
        );
        hold(&mut game, removed);
        assert!(
            !piercing(&mut game),
            "a spear without the component does not"
        );
        // A stick has neither the component nor a spear's kinetic weapon.
        hold(&mut game, ItemStack::new("minecraft:stick", 1));
        assert!(!piercing(&mut game), "a plain stick does not");
        // The stick with the component patched on pierces.
        let mut added = ItemStack::new("minecraft:stick", 1);
        added.data_mut().set_other(
            "minecraft:piercing_weapon",
            Some(Tag::Compound(Default::default())),
        );
        hold(&mut game, added);
        assert!(piercing(&mut game), "a stick with the component pierces");
    }

    #[test]
    fn attack_range_uses_inclusive_float_bounds() {
        let range = serde_json::json!({
            "min_reach": 2.0, "max_reach": 4.5,
            "min_creative_reach": 2.0, "max_creative_reach": 6.5,
            "hitbox_margin": 0.125,
        });
        for (creative, min, max) in [(false, 1.875, 4.625), (true, 1.875, 6.625)] {
            for distance in [min, max] {
                assert!(attack_range_contains(&range, distance, creative));
            }
            for distance in [min - 0.0001, max + 0.0001] {
                assert!(!attack_range_contains(&range, distance, creative));
            }
        }
        let defaults = serde_json::json!({});
        for (creative, reach) in [(false, 3.0f32), (true, 5.0f32)] {
            let max = f64::from(reach + 0.3f32);
            assert!(attack_range_contains(&defaults, max, creative));
            assert!(!attack_range_contains(&defaults, max + 1e-8, creative));
        }
    }
}
