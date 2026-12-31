use super::*;
use mod_api::ModBlockEntity;

include!("base/level_hooks.rs");
include!("base/client_and_screen_hooks.rs");
include!("base/player_and_block_hooks.rs");
include!("base/entity_and_world_hooks.rs");
include!("base/item_and_lifecycle_hooks.rs");

impl GameLevel<'_> {
    /// `BlockState.isSignalSource`: set `source` for a block of yours that
    /// gives a signal, so redstone wire beside it connects to it. Authoritative
    /// servers only.
    #[inline(always)]
    pub(in crate::game) fn native_is_signal_source(&self, state: BlockStateId, source: &mut bool) {
        self.fire_is_signal_source(state, source);
    }
    /// `BlockState.hasAnalogOutputSignal`: set `output` for a block of yours
    /// that comparators read (how full or far along it is, as a composter's
    /// level), so they ask `native_analog_output`. Asked from inside the
    /// level's update: answer from `state` alone. Authoritative servers only.
    #[inline(always)]
    pub(in crate::game) fn native_has_analog_output(&self, state: BlockStateId, output: &mut bool) {
        self.fire_has_analog_output(state, output);
    }
    /// `BlockState.getAnalogOutputSignal`: the signal a comparator reads from
    /// the block `state` at `pos`, `face` the side that touches the comparator
    /// (or the conductor in front of it). `output` holds vanilla's answer:
    /// change it when the block is yours (0 to 15; anything else is clamped).
    /// Asked only for blocks `native_has_analog_output` answered for, from
    /// inside the level's update: don't change the world here. When the
    /// answer changes without the block's state changing, call
    /// `level.update_neighbors(host, pos, state, NeighbourUpdate::OutputSignal)`; a change of
    /// state through
    /// `native_set_block` or `native_set_block_property` (neighbour updates
    /// on) tells the comparators itself, as vanilla's `Level.setBlock` does.
    /// Authoritative servers only.
    #[inline(always)]
    pub(in crate::game) fn native_analog_output(
        &self,
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockStateId,
        face: Direction,
        output: &mut i32,
    ) {
        self.fire_analog_output(dimension, pos, state, face, output);
    }
}

impl Game<'_> {
    /// The wheel turned over the open screen (`ScreenEvent.MouseScrolled.Pre`,
    /// vanilla's `Screen.mouseScrolled`): `screen` is the screen it is,
    /// `screen.mouse` where the pointer is (so there is no position of its
    /// own), `scroll` the wheel's movement in x and y as the game's own scroll
    /// handler scales it (a line times the wheel sensitivity: with Discrete
    /// Scrolling on, a notch is ±1, its sign only; a touchpad's pixels are
    /// divided by 30), and
    /// `modifiers` GLFW's bits (shift 1, control 2, alt 4, super 8). Set
    /// `canceled` and nothing the screen would scroll moves: not the bundle
    /// under the pointer, nor a list, slider, scrollbar or map. Nothing else
    /// reads the wheel while a screen of the game's is open, so no hotbar slot
    /// changes either.
    ///
    /// It fires before the screen scrolls anything, for the window's wheel
    /// (horizon-ctl's `scroll-at` sends it through the window too), and
    /// while a screen of the game's or the title's is open (Options and the
    /// pack list opened from the title screen count, with no player and no
    /// `menu`; the title's own). It
    /// does not fire on the connect and loading screens or server dialogs and
    /// prompts. The active book or sign editor receives it, including wheels
    /// routed there from a controller. A gamepad's wheel also fires it over a
    /// mod's own screen; one the keyboard's focus sends there does not.
    pub(in crate::game) fn native_screen_mouse_scrolled_pre(
        &self,
        screen: &ScreenView<'_>,
        scroll: [f64; 2],
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_mouse_scrolled_pre(screen, scroll, modifiers, canceled);
    }
    /// `Item.getUseAnimation` of `stack` in use, with the item's vanilla
    /// answer as the starting animation. Asked on the client each first-person
    /// frame and each local or remote player model tick. A spear override is
    /// refused if the item has no kinetic data.
    pub(in crate::game) fn native_use_animation(
        &self,
        stack: &ItemStack,
        animation: &mut UseAnimation,
    ) {
        self.fire_use_animation(stack, animation);
    }
}

impl LevelView<'_> {
    /// On an authoritative server, `BlockState.canSurvive` for `state` at
    /// `pos` (`BlockBehaviour.canSurvive`), before the block answers it: as
    /// it is placed (`BlockItem.canPlace`), from a shape update of a block
    /// whose template checks it (a plant, a torch, a sign: false breaks the
    /// block with its drops), and wherever else vanilla asks. `state` may not
    /// be in the world yet, so decide from `state`. Answer for your own
    /// blocks; on a vanilla block, answer only `Some(false)` (a stricter
    /// rule) or `None`, never `Some(true)`. `Some(false)` refuses the spot,
    /// `Some(true)` allows it, and the block's own rule doesn't run; the
    /// first part returning `Some` wins. The level is read-only. Asked on
    /// every shape update of such a block: keep it short.
    #[inline(always)]
    pub(in crate::game) fn native_can_survive(
        &self,
        dimension: LevelDimension,
        pos: BlockPos,
        state: BlockStateId,
        survives: &mut Option<bool>,
    ) {
        self.fire_can_survive(dimension, pos, state, survives);
    }

    /// A block is about to take the state it is placed in
    /// (`Block.getStateForPlacement(BlockPlaceContext)`), `state` the block's
    /// own default state. Answer only for your blocks: put the state you want
    /// in `answer` as `Some(Some(state))` — a state of that block, as vanilla
    /// sets properties on its own `defaultBlockState` (another block's is
    /// ignored) — or refuse the placement with `Some(None)`: the block goes
    /// nowhere and the stack is kept, as vanilla's `null`. Left empty, the
    /// block's own placement runs. `context` is
    /// vanilla's `BlockPlaceContext` (the clicked face, player view or directional source,
    /// the clicked position, whether the clicked block is being replaced, the
    /// item in hand) and `fluid` the fluid in the position the block would go
    /// in, which a waterlogged block reads. Build the state from `state` with
    /// `native_state_with_property`, and know whether `state` is yours with
    /// `native_state_block`. It is asked for every placer that goes
    /// through vanilla's placement (a player's `BlockItem.place`, a
    /// dispenser's `DirectionalPlaceContext`), and the answer still takes its
    /// survival and entity obstruction checks. A trait mod returns
    /// `Some(Some(state))` to choose a state, `Some(None)` to refuse, or
    /// `None` to leave the answer to the next mod or vanilla.
    /// Asked on both sides: authoritative servers and remote clients during
    /// dry placement prediction.
    #[inline(always)]
    #[allow(clippy::option_option)]
    pub(in crate::game) fn native_state_for_placement(
        &self,
        dimension: LevelDimension,
        state: BlockStateId,
        context: &PlacementContext,
        fluid: mod_api::FluidState,
        answer: &mut Option<Option<BlockStateId>>,
    ) {
        self.fire_state_for_placement(dimension, state, context, fluid, answer);
    }
}

impl HitLevel<'_> {
    /// NeoForge's `LivingIncomingDamageEvent`: `LivingEntity.hurtServer`, past its guards (an
    /// invulnerable or dead entity, fire on a fire-resistant one), is about to hurt entity
    /// `entity` of type `kind` (`minecraft:zombie`, `minecraft:player`) by `source`: its damage
    /// type (`minecraft:fall`), causing entity (`DamageSource.getEntity`: the shooter of an
    /// arrow), direct entity (`getDirectEntity`: the projectile's entity id when the
    /// damage type names one, on a player, mob or ender dragon; 0 for `magic()` and any
    /// other source with no direct entity, even during that projectile's impact), and
    /// where it comes from (`getSourcePosition`). `victim` is where the entity stands and
    /// looks, and `weapon` the direct entity's weapon (`getWeaponItem`) when it is known.
    /// `container` holds the damage before any reduction: change its `new_damage`, or the
    /// invulnerability ticks a fresh hit leaves (vanilla's 20), or set `canceled` and nothing
    /// of `hurtServer` happens (no damage, hurt sound, knockback, cooldown, statistics or
    /// criteria); a canceled hit on the ender dragon still counts as landed (`EnderDragon.hurt`
    /// returns true whatever `reallyHurt` did). It fires on every damage route, for players,
    /// mobs and the ender dragon. The level is the hit's: its blocks, random and own
    /// attachments; the hurt entity is in the middle of its hit.
    pub(in crate::game) fn native_living_incoming_damage(
        &mut self,
        call: mod_api::__private::LivingIncomingDamageCall<'_>,
    ) {
        self.fire_living_incoming_damage(call);
    }
    /// NeoForge's `LivingKnockBackEvent`: `LivingEntity.knockback` is about to push entity
    /// `entity` of type `kind` (`minecraft:zombie`, `minecraft:player`) `strength` away from the
    /// direction (`x`, `z`), on the raw strength, before the entity's knockback resistance takes
    /// its share and its motion changes. Vanilla's direction points at the source of a hit (the
    /// attacker's side), and the entity is pushed the other way. `source` is the push's
    /// `DamageSource`, named as `native_living_incoming_damage` names a hit's. `attacker` is the
    /// attacking entity's network id, falling back to the victim's last hurt-by mob, or 0 when
    /// unknown; `attacker_main` and `attacker_off` are what it holds (a player's selected and
    /// off-hand stacks, a mob's main hand), none when unknown. Change `strength`, `x` or `z`, or
    /// set `canceled`, and the push follows them: canceled, the entity's motion is left alone. A
    /// `strength` of 0 or less after the hook is no push, and a direction too short to tell
    /// draws a random one after it, as in vanilla. A value a mod leaves that is not a finite
    /// number is put back as it was. It fires for the players, mobs and armor stands the game
    /// knocks back: a hit's own push, a sprinting or Knockback hit, a sweep, a spear, a
    /// shield's push on its holder, a goat's ram and a mob's melee push. It does not fire for a
    /// sulfur cube with a block that a hit with a causing entity knocks back
    /// (`SulfurCube.knockback` does not call `super` there), for the pushes vanilla doesn't make
    /// with `LivingEntity.knockback` (the ender dragon's wings, Punch arrows, explosions, wind
    /// charges, a mace smash's area, a hoglin's throw), nor for the ones Horizon makes another
    /// way (the ender dragon's). The level is the hit's: its blocks, random and own attachments.
    pub(in crate::game) fn native_living_knockback(
        &mut self,
        call: mod_api::__private::LivingKnockbackCall<'_>,
    ) {
        self.fire_living_knockback(call);
    }
}

/// Server-level helpers for native mods.
#[allow(dead_code)]
impl GameLevel<'_> {
    /// Sets property `key` of the block at `pos` to `value` with
    /// `Level.setBlock(pos, state, flags)`, from a hook that gets the level's
    /// `ticks` (`native_random_tick`, `native_tick_block`). A crop's random
    /// tick grows it with `flags::UPDATE_CLIENTS`: neighbours' shapes update,
    /// but no neighbour gets `neighborChanged` and comparators aren't told;
    /// `flags::UPDATE_ALL` does both. `UPDATE_CLIENTS` sends a block update;
    /// `UPDATE_INVISIBLE` suppresses its notification only on clients, as in
    /// `Level.setBlock`. Any loaded position, not only
    /// the hook's; true when the block changed, false off an authoritative
    /// server, when the block has no such property or value, `pos` is not
    /// loaded, or the property already has `value` (no write, as
    /// `Level.setBlock` returns false for an unchanged state). Elsewhere,
    /// `Game::native_set_block_property_with` does the same.
    pub(in crate::game) fn native_set_block_property(
        &mut self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        key: &str,
        value: &str,
        flags: i32,
    ) -> bool {
        if !self.native_authoritative {
            return false;
        }
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let state = self.block_state(at);
        let Some(id) = property_change(self.registry, state, key, value) else {
            return false;
        };
        let b = self.behaviours;
        b.set_block(self, ticks, at, id, flags)
    }
}

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// The server-owned holders' attachments; `TYPE.get(host, holder)` reads
    /// one. On a client it is the copy of what the server synced: `set` and
    /// `remove` change only the copy.
    pub(in crate::game) fn attachments(&mut self) -> &mut dyn AttachmentStore {
        self
    }
    /// Read a loaded, light-emitting block. No implicit chunk loading.
    pub(in crate::game) fn lit_block_name(&self, pos: [i32; 3]) -> Option<mod_api::BlockKey> {
        self.world
            .chunks
            .contains_key(&(pos[0].div_euclid(16), pos[2].div_euclid(16)))
            .then(|| {
                self.res
                    .facts()
                    .get(self.world.block(pos[0], pos[1], pos[2]))
            })
            .filter(|f| f.emission > 0)
            .and_then(|f| mod_api::__private::block_key(&f.name))
    }
    /// A small local vanilla particle; caller should rate-limit emission.
    pub(in crate::game) fn flame_particle(&mut self, at: [f64; 3], soul: bool) {
        use horizon_client::particles::{ParticleOptions, ParticleType};
        if !self.native_window() || at.iter().any(|v| !v.is_finite()) {
            return;
        }
        let Some(p) = self.native_player() else {
            return;
        };
        if (at[0] - p.x).powi(2) + (at[1] - p.y).powi(2) + (at[2] - p.z).powi(2) > 1024.0 {
            return;
        }
        let kind = if soul {
            ParticleType::SoulFireFlame
        } else {
            ParticleType::Flame
        };
        self.particles
            .add(&ParticleOptions::simple(kind), at, [0.0, 0.01, 0.0]);
    }
    /// Whether the player left mod `mod_id` on in Options > Mods. A mod
    /// turned off does nothing (check this first in each hook) until the
    /// launcher's next build leaves it out.
    pub(in crate::game) fn on(&self, mod_id: &str) -> bool {
        !self.settings.mods.is_native_disabled(mod_id)
    }
    /// The most of the item `item` one slot holds (`Item.getDefaultMaxStackSize`),
    /// or `None` for an unknown item: for a mod's container that fills or
    /// merges stacks itself.
    pub(in crate::game) fn max_stack_size(&self, item: mod_api::ItemKey) -> Option<u32> {
        self.res
            .items()
            .get(mod_api::__private::item_key_id(item)?)
            .map(|i| i.max_stack)
    }
    pub(in crate::game) fn max_damage(&self, item: mod_api::ItemKey) -> Option<u32> {
        self.res
            .items()
            .get(mod_api::__private::item_key_id(item)?)
            .map(|i| i.max_damage)
    }
    pub(in crate::game) fn item_key(&self, id: &mod_api::Identifier) -> Option<mod_api::ItemKey> {
        mod_api::__private::item_key_by_identifier(id)
    }
    /// Sets property `key` of the block at `pos` to `value`, as a furnace's
    /// tick sets its `lit` (`Level.setBlock` with `UPDATE_ALL`: neighbours
    /// and clients are told); true when the block changed, false when the
    /// block has no such property or value, or the property already has
    /// `value` (as `Level.setBlock` for an unchanged state). The block
    /// entity stays.
    pub(in crate::game) fn set_block_property(
        &mut self,
        pos: [i32; 3],
        key: &str,
        value: &str,
    ) -> bool {
        self.set_block_property_with(pos, key, value, flags::UPDATE_ALL)
    }
    /// `native_set_block_property` with `Level.setBlock`'s `flags`, as a
    /// brewing stand's tick sets its bottles with `flags::UPDATE_CLIENTS`.
    /// Players get the write when `UPDATE_CLIENTS` is set; false when this
    /// window isn't a server, and in each case `native_set_block_property`
    /// returns false.
    pub(in crate::game) fn set_block_property_with(
        &mut self,
        pos: [i32; 3],
        key: &str,
        value: &str,
        flags: i32,
    ) -> bool {
        // As `native_set_block`: a window that isn't a server holds a copy.
        if self.serving.is_none() && self.options.dedicated.is_none() {
            return false;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let Some(id) = property_change(&self.pack.assets.registry, state, key, value) else {
            return false;
        };
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.set_block(level, ticks, at, id, flags))
    }
    /// Sends clients the block at `pos` and its block entity's update tag
    /// (`native_block_entity_update_tag`) again, as `Level.sendBlockUpdated`
    /// does: with the level's other block changes, to the players who see its
    /// chunk, once however often it is called before then. Changes made in a
    /// block entity's tick go out at the start of the next tick, as vanilla's
    /// do (`ServerLevel.tick` broadcasts chunks before it ticks block
    /// entities). Call it when what clients show changed (a machine started),
    /// not for every tick's progress: a menu's data slots carry that. Nothing
    /// happens for an unloaded block. It also sends the one-shot fields of
    /// `ModBlockEntityView::set_client_update_fields`.
    pub(in crate::game) fn block_entity_sync(&mut self, pos: [i32; 3]) {
        if !self.world.loaded(pos[0], pos[2]) {
            return;
        }
        if let Some(log) = self.world.block_log.as_mut() {
            log.push((pos[0], pos[1], pos[2]));
        }
    }
    /// Plays `sound` for this player only (`SoundPlay`'s event: `minecraft:ui.button.click`,
    /// or a mod's own from its `assets/<id>/sounds.json`): nothing is sent to the server, and
    /// other players don't hear it. It takes `&self`, so a screen, key or mouse hook can play
    /// one: the sound is queued and starts at the next audio update (once a client tick),
    /// `after` ticks counted from then (0 to 1200, a minute; `SoundEngine.playDelayed`). `SoundPlay::ui` plays it at the listener as an interface sound
    /// (`SimpleSoundInstance.forUI`); `SoundPlay::at` at a position in the client's level,
    /// fading with distance (`volume` past 1 carries farther, 16 blocks times the volume), as
    /// thunder heard after the flash or a blast heard when its shock wave arrives. Its
    /// `SoundRef` follows and controls this play: `state`, `stop` and `fade`. None, with nothing
    /// played, on a server or for a value out of range; an event the resources don't have plays
    /// nothing, as vanilla's, and its handle reads `Stopped` once the update has tried it.
    pub(in crate::game) fn play_local_sound(
        &self,
        sound: &SoundPlay,
        after: u32,
    ) -> Option<SoundRef> {
        if !self.native_window() || !local_sound_ok(sound, after) {
            return None;
        }
        Some(self.mod_sounds.queue(sound, after))
    }
    /// Plays a client mod's own samples for this player only, as `play_local_sound` plays an
    /// event: signed 16-bit PCM, interleaved, `channels` (1 or 2) to a frame at `rate` frames a
    /// second (8000 to 192000), beginning `start` frames in. `sound` says how it plays; its event
    /// names the play and isn't loaded. None, with nothing played, on a server, for a value out of
    /// range, an empty clip, a `start` past its end or more than `MAX_PCM_SAMPLES` samples.
    pub(in crate::game) fn play_local_pcm(
        &self,
        sound: &SoundPlay,
        samples: &[i16],
        rate: u32,
        channels: u16,
        start: u32,
        after: u32,
    ) -> Option<SoundRef> {
        use crate::game::native_local_sounds::MAX_PCM_SAMPLES;
        let frames = samples.len() / usize::from(channels.max(1));
        if !self.native_window()
            || !local_sound_ok(sound, after)
            || !(1..=2).contains(&channels)
            || !(8_000..=192_000).contains(&rate)
            || samples.is_empty()
            || samples.len() > MAX_PCM_SAMPLES
            || !samples.len().is_multiple_of(usize::from(channels))
            || start as usize >= frames
        {
            return None;
        }
        let samples = samples.iter().map(|&s| f32::from(s) / 32768.0).collect();
        Some(
            self.mod_sounds
                .queue_pcm(sound, samples, rate, channels, u64::from(start), after),
        )
    }
    /// The particles alive in the client's level (`ParticleEngine.countParticles`): 0 once
    /// a clear is asked, and on a server.
    pub(in crate::game) fn particle_count(&self) -> u32 {
        if !self.native_window() || self.mod_clear_particles.get() {
            return 0;
        }
        u32::try_from(self.client_particle_count()).unwrap_or(u32::MAX)
    }
    /// `ParticleEngine.clearParticles`: every particle and emitter goes before the next
    /// frame is drawn or the next particle tick runs, whichever comes first. It takes
    /// `&self`, so a screen or render hook can ask, as with `play_local_sound`.
    /// False on a server.
    pub(in crate::game) fn clear_particles(&self) -> bool {
        if !self.native_window() {
            return false;
        }
        self.mod_clear_particles.set(true);
        true
    }
    /// The GUI's size in GUI pixels, width then height.
    pub(in crate::game) fn native_size(&self, draw: &HudBatch) -> [f32; 2] {
        [draw.width, draw.height]
    }
    /// A rectangle in GUI pixels, `argb` (0x78000000 is the extras' box).
    pub(in crate::game) fn native_fill(&self, batch: &mut HudBatch, rect: [f32; 4], argb: u32) {
        let [x, y, w, h] = rect;
        let [a, r, g, b] = argb.to_be_bytes();
        batch.fill(&self.gui.atlas, x, y, w, h, rgba(r, g, b, a));
    }
    /// A mod's own RGBA image, uploaded into the HUD atlas slot
    /// `MOD_IMAGE_SPRITE` and drawn with
    /// `native_sprite`: its own source rectangle crops and stretches it. `rgba`
    /// is `width * height` pixels of four bytes, each side at most
    /// `MOD_IMAGE_SIZE`; false when it is not that
    /// size. The upload costs a texture patch of the image, so send one when the
    /// image changed, not every frame.
    pub(in crate::game) fn mod_image(&mut self, width: u32, height: u32, rgba: &[u8]) -> bool {
        let Some(rect) = self
            .gui
            .atlas
            .sprites
            .get(crate::hud::MOD_IMAGE_SPRITE)
            .copied()
        else {
            return false;
        };
        if !mod_image_fits(width, height, rgba.len(), rect.w, rect.h) {
            return false;
        }
        let (w, h) = (self.gui.atlas.width as f32, self.gui.atlas.height as f32);
        self.map_patches.push(horizon_client::font::Patch {
            x: (rect.u0 * w).round() as u32,
            y: (rect.v0 * h).round() as u32,
            width,
            height,
            rgba: rgba.to_vec(),
        });
        true
    }
    /// Part `src` (`[x, y, w, h]` in the sprite's own pixels) of sprite
    /// `name` (a GUI sprite id such as `container/slot`, `minecraft:container/slot`,
    /// or `mymod:panel`, as well as dynamic textures and registered atlas sprites),
    /// drawn stretched into `dst` (`[x, y, w, h]` in GUI pixels), every texel
    /// multiplied by `tint` (`0xAARRGGBB`, a fluid's colour) when there is one.
    /// False when there is no such sprite.
    pub(in crate::game) fn native_sprite(
        &self,
        batch: &mut HudBatch,
        name: &str,
        src: [f32; 4],
        dst: [f32; 4],
        tint: Option<u32>,
    ) -> bool {
        let [a, red, green, blue] = tint.unwrap_or(u32::MAX).to_be_bytes();
        let color = rgba(red, green, blue, a);
        if let Some((handle, [w, h])) = self.dynamic_textures.lookup(name) {
            let (wf, hf) = (w as f32, h as f32);
            let r = horizon_client::hud::Rect {
                u0: src[0] / wf,
                v0: src[1] / hf,
                u1: (src[0] + src[2]) / wf,
                v1: (src[1] + src[3]) / hf,
                w,
                h,
            };
            let start = batch.vertices.len();
            batch.rect_uv(dst[0], dst[1], dst[2], dst[3], r, color);
            batch.blend_since(start, horizon_client::hud::Blend::DynamicTexture(handle));
            return true;
        }
        draw_gui_sprite(&self.gui.atlas, batch, name, src, dst, tint)
    }
    /// A quad of corners `corners` (in GUI pixels, in order round it) showing sprite `name`, with
    /// `uv` the texture coordinates of each corner in sprite units, every texel multiplied by
    /// `tint` (`0xAARRGGBB`) when there is one. Atlas sprite UVs must stay in `0..=1`; dynamic
    /// textures sample with their own sampler. False, with nothing drawn, when there is no such
    /// sprite, a corner, UV or `translation` is not finite, or an atlas sprite UV is outside
    /// `0..=1`.
    pub(in crate::game) fn native_sprite_quad(
        &self,
        batch: &mut HudBatch,
        name: &str,
        corners: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        tint: Option<u32>,
        translation: [f32; 2],
    ) -> bool {
        draw_sprite_quad(
            &self.gui.atlas,
            &self.dynamic_textures,
            batch,
            name,
            corners,
            uv,
            tint,
            translation,
        )
    }
    /// Item `item`'s icon (`mymod:machine`) with its top left at `at`,
    /// `size` GUI pixels square (16 in a slot); false for an unknown item.
    pub(in crate::game) fn native_item(
        &self,
        batch: &mut HudBatch,
        item: &str,
        at: [f32; 2],
        size: f32,
    ) -> bool {
        if self.res.items().get(item).is_none() {
            return false;
        }
        let start = batch.vertices.len();
        self.draw_item_model(batch, &ItemStack::new(item, 1), at[0], at[1]);
        batch.scale_since(start, at[0], at[1], size / 16.0, size / 16.0);
        true
    }
    /// Draw a stack and its slot decorations, except the count, at `at`,
    /// `size` GUI pixels square. False when nothing was drawn: an unknown item
    /// or an empty stack (air, or a count of 0, as `ItemStack.isEmpty`).
    pub(in crate::game) fn native_item_stack(
        &self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        at: [f32; 2],
        size: f32,
    ) -> bool {
        // GuiGraphicsExtractor.item and itemDecorations draw nothing for an
        // empty stack.
        if &*stack.item == "minecraft:air" || stack.count == 0 {
            return false;
        }
        if self.res.items().get(&stack.item).is_none() {
            return false;
        }
        let start = batch.vertices.len();
        self.draw_item_model(batch, stack, at[0], at[1]);
        // Inside `item_icon_draw` the stock decorations still follow at the normal place.
        if !super::item_icon_draw::in_icon_hook() {
            self.draw_item_decorations(batch, stack, at[0], at[1], Some(String::new()));
        }
        batch.scale_since(start, at[0], at[1], size / 16.0, size / 16.0);
        true
    }
    /// Item `item`'s icon drawn with model `model` (`minecraft:paper` as
    /// `mymod:wheel_icon`, an `item_model` of a content mod's), as `native_item`
    /// draws one; false for an unknown item.
    pub(in crate::game) fn native_item_model(
        &self,
        batch: &mut HudBatch,
        item: &str,
        model: &str,
        at: [f32; 2],
        size: f32,
    ) -> bool {
        if self.res.items().get(item).is_none() {
            return false;
        }
        let mut stack = ItemStack::new(item, 1);
        let mut data = horizon_client::item_data::StackData::default();
        data.set_other(
            "minecraft:item_model",
            Some(horizon_core::nbt::Tag::String(model.into())),
        );
        stack.extra = Some(std::sync::Arc::new(data));
        let start = batch.vertices.len();
        self.draw_item_model(batch, &stack, at[0], at[1]);
        batch.scale_since(start, at[0], at[1], size / 16.0, size / 16.0);
        true
    }
    /// A quad of corners `points` (in order round it) in GUI pixels, `argb`:
    /// a wedge, a slanted bar, what `native_fill`'s rectangles can't draw.
    pub(in crate::game) fn native_quad(
        &self,
        batch: &mut HudBatch,
        points: [[f32; 2]; 4],
        argb: u32,
    ) {
        let [a, r, g, b] = argb.to_be_bytes();
        batch.fill_quad(&self.gui.atlas, points, rgba(r, g, b, a));
    }
    /// Opens a screen of mod `mod_id`'s own over the world or title: the screen hooks
    /// fire over it as over any other, so the mod draws it in
    /// `native_screen_render_post` and takes its clicks, scroll, keys and
    /// typing there; the mouse is freed, and Escape closes it. Every mod's own
    /// screen has the `ScreenView.id` `mod`, so a mod's screen hooks
    /// check `mod_screen()` is its own before drawing. It doesn't pause
    /// a single-player game (as the inventory doesn't). True when it is open:
    /// false while another screen is (or another mod's), over a book,
    /// a sign editor, a dialog or a prompt, while the world
    /// loads, and anywhere but the window's own client (the server thread, a dedicated server). A
    /// gamepad's clicks, wheel and drags reach the mouse hooks as the mouse's do, B and Start ask
    /// the Escape hook first, and the on-screen keyboard types into a focused `widget_text_field`.
    /// Controller activation also reaches `screen_action_pre`.
    pub(in crate::game) fn mod_screen_open(&mut self, mod_id: &str) -> bool {
        if Self::another_mods(mod_id) {
            return false;
        }
        // What `screen_hooks_open` would refuse: the mod's
        // screen would be up with no hook to draw or click it.
        if self.renderer.is_none() {
            return self.mod_screen() == Some(mod_id);
        }
        self.open_mod_screen(mod_id)
    }
    /// [`Self::mod_screen_open`] once a window is known to draw the screen.
    fn open_mod_screen(&mut self, mod_id: &str) -> bool {
        let blocked = self.mod_screen_blocked();
        let owner = self.mod_screen();
        if let Some(open) = mod_screen_opens(self.screen, blocked, owner, mod_id) {
            return open;
        }
        self.native_mod_screen = Some(mod_id.to_owned());
        self.native_replaced_screen = None;
        self.set_screen(Screen::Mod);
        if self.screen != Screen::Mod {
            // `screen_opening` kept the world.
            self.native_mod_screen = None;
            self.native_replaced_screen = None;
            return false;
        }
        self.mod_screen() == Some(mod_id)
    }
    /// Opens a screen of mod `mod_id`'s own over an open server menu's
    /// container screen without closing the menu: no container-close packet is
    /// sent, and Escape, `close_screen` or `mod_screen_close` returns to the
    /// covered container screen.
    pub(in crate::game) fn mod_screen_open_over_menu(&mut self, mod_id: &str) -> bool {
        if self.renderer.is_none() {
            return false;
        }
        self.open_mod_screen_over_menu(mod_id)
    }
    /// The open server menu's `(window_id, generation)`, or `None` when no
    /// server menu is open (the world, or the player's own inventory).
    pub(in crate::game) fn open_menu_key(&self) -> Option<(i32, u64)> {
        let r = self.remote.as_ref()?;
        let (window, _) = r.menu.as_ref()?;
        Some((*window, r.menu.generation))
    }
    /// The server menu `(window_id, generation)` a shown mod sub-screen is
    /// currently covering, if the sub-screen is still up and the same menu
    /// instance is still open on the connection.
    pub(in crate::game) fn mod_screen_menu(&self) -> Option<(i32, u64)> {
        if self.screen != Screen::Mod {
            return None;
        }
        let key = self.native_mod_screen_menu?;
        (self.open_menu_key() == Some(key)).then_some(key)
    }
    /// Opens a mod sub-screen over the currently shown server menu container
    /// screen (or replaces an existing sub-screen over the same menu),
    /// bypassing only the renderer check so headless unit tests can exercise it.
    pub(in crate::game) fn open_mod_screen_over_menu(&mut self, mod_id: &str) -> bool {
        if self.mod_screen_blocked() {
            return false;
        }
        let (menu_key, replacing_sub) = match self.screen {
            Screen::Inventory => {
                let Some(key) = self.open_menu_key() else {
                    return false;
                };
                (key, false)
            }
            Screen::Mod => {
                let Some(key) = self.mod_screen_menu() else {
                    return false;
                };
                if self.mod_screen() == Some(mod_id) {
                    return true;
                }
                (key, true)
            }
            _ => return false,
        };
        let mut owner = mod_id;
        if self.screen_hooks_heard() {
            let decision = {
                let current = self.screen_change_view(self.screen);
                let new = self.screen_change_view(Screen::Mod);
                self.decide_screen(&current, &new, replacing_sub)
            };
            match decision {
                ScreenDecision::Keep => return false,
                ScreenDecision::ModScreen(answering_mod) => owner = answering_mod,
                ScreenDecision::Vanilla(target, mod_id) => {
                    // This call promises to keep the menu open. A vanilla
                    // screen replaces the menu rather than covering it.
                    log::warn!(
                        "Mod `{mod_id}` asked screen_opening for ScreenTarget::{target:?} over a server menu"
                    );
                }
                ScreenDecision::Open => {}
            }
        }
        self.pad_clear_focus();
        self.native_mod_screen_menu = Some(menu_key);
        if replacing_sub {
            self.screen_state.observed = None;
        }
        self.apply_screen_with_mod_book(Screen::Mod, Some(owner));
        if !replacing_sub && self.mod_screen().is_some() {
            self.native_replaced_screen = Some(ReplacedScreen::Stock(Screen::Inventory));
        }
        self.mod_screen() == Some(mod_id)
    }
    /// Closes mod `mod_id`'s own screen, if it is open.
    pub(in crate::game) fn mod_screen_close(&mut self, mod_id: &str) {
        if self.mod_screen() == Some(mod_id) && !Self::another_mods(mod_id) {
            self.close_mod_screen();
        }
    }
    /// The mod whose own screen is open, if one is (Escape, or another screen
    /// replacing it, closes it).
    pub(in crate::game) fn mod_screen(&self) -> Option<&str> {
        self.native_mod_screen
            .as_deref()
            .filter(|_| self.screen == Screen::Mod)
    }
    /// Grabs (`grab`) or frees the pointer over mod `mod_id`'s own screen,
    /// as the world grabs it: hidden and held, its motion read with
    /// `mod_screen_mouse_motion` instead of turning the player. True when the
    /// pointer is grabbed after the call: false when releasing, when `mod_id`'s
    /// screen is not open, when the window cannot grab it now (unfocused), or
    /// when the `mouse_grab_pre` hook keeps it free; the wish is kept, so the
    /// pointer is grabbed when the focus returns. Any
    /// change of screen ends the grab, and closing the screen to the world
    /// grabs the pointer for the world as before.
    pub(in crate::game) fn mod_screen_grab_pointer(&mut self, mod_id: &str, grab: bool) -> bool {
        if self.mod_screen() != Some(mod_id) {
            return false;
        }
        self.native_screen_pointer.grab = grab;
        if grab != self.captured {
            self.capture(grab);
        }
        if grab && !self.captured {
            // Refused: the window keeps the wish for its focus.
            self.regrab_on_refocus = true;
        }
        grab && self.captured
    }
    /// The motion of the grabbed pointer over mod `mod_id`'s own screen since
    /// it opened, summed, in the raw device units the world's mouse look turns
    /// by; it doesn't change while the pointer is free (read `cursor` then).
    /// None when `mod_id`'s screen is not open.
    pub(in crate::game) fn mod_screen_mouse_motion(&self, mod_id: &str) -> Option<[f64; 2]> {
        (self.mod_screen() == Some(mod_id)).then(|| self.native_screen_pointer.motion())
    }
    /// Active Options page name (`"key_binds"`, `"controls"`, `"main"`, ...) when
    /// `Screen::Options` is open, or `None` otherwise.
    pub(in crate::game) fn options_page(&self) -> Option<String> {
        options_page_name(self.screen, self.ui.options.page())
    }
    /// Opens mod `mod_id`'s own settings page (`Options > Mods > <mod> > Config`)
    /// as the only page of Options over the world. Escape or Done returns to
    /// the world. False, opening nothing, when another mod is calling, the mod
    /// has no registered settings, or any screen other than the world or
    /// Options is up.
    pub(in crate::game) fn open_mod_settings(&mut self, mod_id: &str) -> bool {
        if Self::another_mods(mod_id)
            || self.mod_screen_blocked()
            || !matches!(self.screen, Screen::Playing | Screen::Options)
        {
            return false;
        }
        self.list_native_mods();
        let Some(index) = self.settings.mods.installed.iter().position(|row| {
            row.id == mod_id
                && row
                    .native
                    .as_ref()
                    .is_some_and(|page| !page.settings.is_empty())
        }) else {
            return false;
        };
        let recipes_return = self.panel.recipes_settings_return;
        let to_world_options = self.options_to_world_options;
        let from_title = self.options_from_title;
        self.panel.recipes_settings_return = Some(Screen::Playing);
        self.open_options_at(false, horizon_client::options_ui::Page::NativeMod(index));
        if self.screen != Screen::Options {
            self.panel.recipes_settings_return = recipes_return;
            self.options_to_world_options = to_world_options;
            self.options_from_title = from_title;
            return false;
        }
        self.options_to_world_options = false;
        self.capture(false);
        true
    }
    pub(in crate::game) fn named_options_page(
        name: &str,
    ) -> Option<horizon_client::options_ui::Page> {
        OPTIONS_PAGE_NAMES
            .iter()
            .find_map(|&(page, id)| (id == name).then_some(page))
    }
    /// The open menu's title (the block's name, or the one it was given),
    /// as plain text.
    pub(in crate::game) fn screen_title(&self) -> Option<String> {
        self.remote_menu_title().map(|t| t.plain())
    }
    /// Where the mouse is, in GUI pixels: where a mod moves it (`set_pointer`) from the call on.
    pub(in crate::game) fn cursor(&self) -> [f32; 2] {
        let (x, y) = self
            .pointer_request
            .get()
            .unwrap_or_else(|| self.cursor.input());
        [x, y]
    }
    /// Where the screens hear the mouse, in GUI pixels (`MouseHandler.xpos`, `ypos`): a mod's
    /// `set_pointer` moves it when the move is made, as the cursor callback moves vanilla's, so a
    /// press and the slot it lands on agree.
    pub(in crate::game) fn screen_mouse(&self) -> [f32; 2] {
        self.cursor.input().into()
    }
    /// A line of text at `(x, y)` in GUI pixels, in `argb` as vanilla's `GuiGraphics` takes it
    /// (`0xFFFFFFFF` is opaque white). Fully transparent text draws nothing, as vanilla's.
    pub(in crate::game) fn native_text(
        &self,
        batch: &mut HudBatch,
        text: &str,
        at: [f32; 2],
        argb: u32,
        shadow: bool,
    ) {
        let [a, r, g, b] = argb.to_be_bytes();
        if a == 0 {
            return;
        }
        let [x, y] = at;
        batch.text_styled(
            &self.gui.atlas,
            &Text::literal(text),
            x,
            y,
            rgba(r, g, b, a),
            shadow,
        );
    }
    /// [`native_text`](Self::native_text) scaled by `scale` about `at`, for
    /// `DrawContext::text_scaled`: a scale that is not finite, zero or
    /// negative draws nothing, as does fully transparent text.
    pub(in crate::game) fn native_text_scaled(
        &self,
        batch: &mut HudBatch,
        text: &str,
        at: [f32; 2],
        argb: u32,
        shadow: bool,
        scale: f32,
    ) {
        let [a, r, g, b] = argb.to_be_bytes();
        if a == 0 {
            return;
        }
        let [x, y] = at;
        batch.text_styled_scaled(
            &self.gui.atlas,
            &Text::literal(text),
            x,
            y,
            rgba(r, g, b, a),
            shadow,
            scale,
        );
    }
    /// The clock of the world this window shows, for client mods: its game
    /// time and time of day as the server last sent them
    /// (`ClientboundSetTimePacket`), advanced each tick between packets; none
    /// on the title screen.
    pub(in crate::game) fn clock(&self) -> Option<mod_api::Clock> {
        self.player.is_some().then_some(mod_api::Clock {
            game_time: self.world.game_time,
            day_time: self.world.day_time,
        })
    }
    /// The client's tick rate state as the server last synchronised it
    /// (`ClientLevel.tickRateManager`), `None` outside a client world.
    pub(in crate::game) fn tick_rate(&self) -> Option<mod_api::ClientTickRate> {
        self.remote
            .as_ref()
            .is_some_and(|r| r.has_level())
            .then(|| {
                mod_api::ClientTickRate::new(
                    self.clock.rate(),
                    self.clock.frozen(),
                    self.clock.frozen_ticks_to_run(),
                )
            })
    }
    /// The saved key and modifiers for an owner-bound registration, or its declared default.
    pub(in crate::game) fn mod_key(
        &self,
        mod_id: &str,
        name: &str,
    ) -> Option<(String, ClientModifiers)> {
        let mappings = mod_api::__private::key_mappings();
        let (_, registration) = mappings
            .iter()
            .find(|(owner, mapping)| *owner == mod_id && mapping.id == name)?;
        let (key, modifiers) = self.settings.mods.binding(
            mod_id,
            name,
            (&registration.key, registration.modifiers.bits),
        );
        Some((key, ClientModifiers::new(modifiers)))
    }
    /// The instance (game) folder, which its players share: `saves/`,
    /// `resourcepacks/`, `shaderpacks/` and `horizon-mods/` are in it, and the
    /// title's screens create worlds and read packs there. A world's own
    /// `datapacks/` is in that world's folder (`saves/<world>/datapacks`).
    /// The folder the game runs in (`--player-dir` moves a player's options
    /// and servers only, not the instance). Nothing is created.
    ///
    /// Not on wasm: a path in the game's file system, which a wasm mod has none of; a wasm mod
    /// reads its own data and assets through reload listeners.
    pub(in crate::game) fn instance_dir(&self) -> PathBuf {
        Self::game_dir()
    }
    /// A mod's setting `key` (one file per key in `native_data_dir`). A mod's hook or part reads
    /// only its own mod's: another mod's id gives None.
    pub(in crate::game) fn setting(&self, mod_id: &str, key: &str) -> Option<String> {
        if Self::another_mods(mod_id) {
            return None;
        }
        mod_settings::read_kept(&self.native_data_dir(mod_id), mod_id, key)
    }
    pub(super) fn stored_setting(&self, mod_id: &str, key: &str) -> Option<String> {
        mod_settings::read_raw(&self.native_data_dir(mod_id), mod_id, key)
    }
    /// A text or list setting as kept, untrimmed.
    pub(super) fn whole_setting(&self, mod_id: &str, key: &str) -> Option<String> {
        mod_settings::read_whole(&self.native_data_dir(mod_id), mod_id, key)
    }
    /// Keeps a mod's setting `key`. A mod's hook or part keeps only its own mod's.
    pub(in crate::game) fn set_setting(&self, mod_id: &str, key: &str, value: &str) {
        if Self::another_mods(mod_id) {
            return;
        }
        self.store_setting(mod_id, key, value);
    }
    pub(super) fn store_setting(&self, mod_id: &str, key: &str, value: &str) -> bool {
        mod_settings::store(&self.native_data_dir(mod_id), mod_id, key, value)
    }
    /// A mod's hook or part is running, and `mod_id` is another mod's.
    fn another_mods(mod_id: &str) -> bool {
        mod_api::content::crash::current_native_mod().is_some_and(|running| running != mod_id)
    }
    /// Shows the panel beside container screens with these items (at most
    /// 65536), as the game's own slots in pages, with a search box; the
    /// player's clicks, searches and keys over items come back as
    /// `native_panel_event`. The panel is the last mod's to show one; empty
    /// items and no recipe page take yours away.
    pub(in crate::game) fn panel_items(&mut self, mod_id: &str, items: Vec<mod_api::Stack>) {
        self.panel.show_items(mod_id, items);
    }
    /// The recipes of type `kind` (`minecraft:smelting`, `mymod:crusher`), vanilla's
    /// types and mods' own alike, from `data/<namespace>/recipe/*.json` of vanilla,
    /// the content mods (`.hmod`) and the world's data packs, in file order: each
    /// one typed (`Recipe`: its ingredients, results, group, cooking time and
    /// experience, or its stonecutting, smithing or special crafting rule),
    /// with its file as JSON for a mod's own type. Dynamic rules are not fixed
    /// outputs; use `LevelRef::craft` to assemble a crafting grid. These are the
    /// recipes in force (`RecipeManager.getAllRecipesFor`): data packs merged and
    /// load conditions held, so a pack's override or removal shows. A data pack
    /// changes them on `/reload`, so look them up again when you need them. Empty
    /// for a type nobody uses and outside a world. These are the server's table on
    /// the server thread, a dedicated server or a LAN host; a client, the
    /// single-player window included, sees vanilla's and the content mods' recipes,
    /// not the world's data packs', unless a mod had the server send it the type
    /// (`native_datapack_sync`).
    pub(in crate::game) fn recipes_of_type(
        &self,
        kind: &str,
    ) -> Arc<[crate::crafting::RecipeSnapshot]> {
        if self.outside_world() {
            return Default::default();
        }
        self.recipes()
            .by_type
            .get(kind)
            .cloned()
            .unwrap_or_default()
    }
    /// The recipe types `recipes_of_type` answers, sorted: each type with a recipe in force
    /// and each type a registered serializer produces. Empty outside a world.
    pub(in crate::game) fn recipe_types(&self) -> Arc<[String]> {
        if self.outside_world() {
            return Default::default();
        }
        let with_recipes = (self.recipes().by_type.iter())
            .filter(|(_, recipes)| !recipes.is_empty())
            .map(|(kind, _)| kind.clone());
        let registered = mod_api::__private::parts_installation::recipe_serializers()
            .into_iter()
            .map(|(_, kind)| kind);
        let mut types: Vec<String> = with_recipes.chain(registered).collect();
        types.sort();
        types.dedup();
        types.into()
    }
    /// An ingredient as a recipe's JSON names it: an item, a `#tag`, or a list
    /// of them, a bare id as `minecraft:` (as vanilla reads it); `test` says
    /// whether a stack fits. Items the game doesn't know are left out; None
    /// for missing tags, invalid inputs or when no named item is known, and
    /// outside a world. Existing-empty tags retain an empty ingredient.
    pub(in crate::game) fn recipe_ingredient(
        &self,
        json: &str,
    ) -> Result<Option<Ingredient>, mod_api::RecipeJsonError> {
        if self.outside_world() {
            return Ok(None);
        }
        let json: serde_json::Value =
            serde_json::from_str(json).map_err(|_| mod_api::RecipeJsonError::InvalidJson)?;
        let qualify = |s: &str| match s.strip_prefix('#') {
            Some(tag) => String::from("#") + &qualified(tag),
            None => qualified(s),
        };
        let json = match &json {
            serde_json::Value::String(s) => serde_json::Value::String(qualify(s)),
            serde_json::Value::Array(a) => serde_json::Value::Array(
                a.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|s| serde_json::Value::String(qualify(s)))
                    .collect(),
            ),
            _ => return Ok(None),
        };
        let items = self.items();
        let Some(ingredient) = horizon_client::crafting::Ingredient::parse(&json, items) else {
            return Ok(None);
        };
        let known: Vec<String> = ingredient
            .order
            .iter()
            .filter(|item| items.get(item).is_some())
            .cloned()
            .collect();
        Ok((ingredient.items.is_empty() || !known.is_empty()).then(|| Ingredient::of(known)))
    }
    /// A fluid ingredient from recipe-file JSON text: a fluid, a `#tag`, a list
    /// of them, or the standard shapes (`neoforge:compound`,
    /// `neoforge:intersection`, `neoforge:difference`), resolved against the
    /// current fluid registry and published fluid tags (including after
    /// reload). Invalid JSON is refused with `RecipeJsonError::InvalidJson`;
    /// unsupported or empty shapes, missing tags, unknown fluids, and calls
    /// outside a world return `Ok(None)`.
    pub(in crate::game) fn recipe_fluid_ingredient(
        &self,
        json: &str,
    ) -> Result<Option<mod_api::FluidIngredient>, mod_api::RecipeJsonError> {
        if self.outside_world() {
            return Ok(None);
        }
        // The server's tags on a client; none published yet leaves every tag missing.
        let none = Default::default();
        let tags = self
            .native_tag_items()
            .map_or(&none, |items| &items.fluid_tag_order);
        parse_recipe_fluid_ingredient(json, tags)
    }
    /// A stack as a recipe's `result` names it: `id` (a bare one as
    /// `minecraft:`), `count` (1 by default, up to 99) and `components`. None
    /// without an `id`, for an item the game doesn't know or a count outside
    /// that, and outside a world.
    pub(in crate::game) fn recipe_result(
        &self,
        json: &str,
    ) -> Result<Option<ItemStack>, mod_api::RecipeJsonError> {
        if self.outside_world() {
            return Ok(None);
        }
        let mut json: serde_json::Value =
            serde_json::from_str(json).map_err(|_| mod_api::RecipeJsonError::InvalidJson)?;
        if let Some(id) = json.as_str() {
            json = qualified(id).into();
        } else if let Some(id) = json["id"].as_str() {
            json["id"] = qualified(id).into();
        }
        Ok(recipe_result(&json).filter(|s| self.items().get(&s.item).is_some()))
    }
    /// The `book_id`s of the recipes the player's recipe book holds now
    /// (the server's book on a server); empty outside a world.
    pub(in crate::game) fn known_recipes(&mut self) -> Arc<[i32]> {
        if self.player.is_none() {
            return Arc::from([]);
        }
        self.known_displays()
    }
    /// Places a recipe in the open screen's grid as a click in the recipe
    /// book does (`ServerboundPlaceRecipePacket`): the inventory's grid or a
    /// crafting table's. `all` places as many as the items allow, as with
    /// Shift. Refused while no such screen is open and for a recipe the
    /// player's book doesn't hold; one missing items shows as a ghost.
    pub(in crate::game) fn place_recipe(&mut self, book_id: i32, all: bool) -> Result<(), String> {
        self.recipe_place(book_id, all)
    }
    /// Transfer a viewer recipe without learning it.
    pub(in crate::game) fn transfer_recipe(&mut self, book_id: i32) {
        self.transfer_viewer_recipe(book_id);
    }
    /// Creative mode only: gives the player `count` of `item`
    /// (`minecraft:diamond`) as taking it from the creative inventory does
    /// (`ServerboundSetCreativeModeSlot`): the selected slot first, then the
    /// hotbar, then the inventory. The count is cut to one stack.
    pub(in crate::game) fn give(
        &mut self,
        item: mod_api::ItemKey,
        count: u32,
    ) -> Result<(), String> {
        let item = mod_api::__private::item_key_id(item).ok_or("unknown item key")?;
        self.recipe_give(item, count)
    }
    /// Creative mode only: gives the player `stack`, preserving components, damage, and the
    /// stack's own `max_stack_size`, syncing changed slots immediately on a remote client, and
    /// returning any remainder that did not fit.
    pub(in crate::game) fn give_stack(
        &mut self,
        stack: &mod_api::ItemStack,
    ) -> Result<Option<mod_api::ItemStack>, mod_api::CreativeGiveError> {
        self.creative_give_stack(stack)
    }
}

const OPTIONS_PAGE_NAMES: &[(horizon_client::options_ui::Page, &str)] = {
    use horizon_client::options_ui::Page;
    &[
        (Page::Main, "main"),
        (Page::Video, "video"),
        (Page::Sound, "sound"),
        (Page::Controls, "controls"),
        (Page::KeyBinds, "key_binds"),
        (Page::Mouse, "mouse"),
        (Page::Chat, "chat"),
        (Page::Accessibility, "accessibility"),
        (Page::Language, "language"),
        (Page::Font, "font"),
        (Page::Packs, "packs"),
        (Page::Mods, "mods"),
        (Page::Graphics, "graphics"),
        (Page::ShaderPacks, "shader_packs"),
    ]
};

/// Parse a fluid recipe ingredient JSON string against the current fluid
/// registry and published fluid tags.
pub(in crate::game) fn parse_recipe_fluid_ingredient(
    json: &str,
    fluid_tag_order: &std::collections::HashMap<String, Vec<String>>,
) -> Result<Option<mod_api::FluidIngredient>, mod_api::RecipeJsonError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|_| mod_api::RecipeJsonError::InvalidJson)?;
    Ok(mod_api::__private::parse_fluid_ingredient(
        &value,
        fluid_tag_order,
        &mod_api::__private::fluid_key,
    )
    .ok())
}

fn options_page_name(screen: Screen, page: horizon_client::options_ui::Page) -> Option<String> {
    if screen != Screen::Options {
        return None;
    }
    let name = OPTIONS_PAGE_NAMES
        .iter()
        .find_map(|&(named_page, id)| (named_page == page).then_some(id))
        .unwrap_or("other");
    Some(name.to_owned())
}

#[cfg(test)]
mod options_page_tests {
    use super::*;

    #[test]
    fn options_page_returns_none_outside_options_and_names_active_page() {
        use horizon_client::options_ui::Page;
        assert_eq!(options_page_name(Screen::Playing, Page::KeyBinds), None);
        assert_eq!(options_page_name(Screen::Paused, Page::Main), None);
        assert_eq!(
            options_page_name(Screen::Options, Page::KeyBinds).as_deref(),
            Some("key_binds")
        );
        assert_eq!(
            options_page_name(Screen::Options, Page::Controls).as_deref(),
            Some("controls")
        );
    }
}

#[cfg(test)]
#[path = "base_tests/screen_open_tests.rs"]
mod screen_open_tests;

#[cfg(test)]
mod text_tests {
    use super::*;

    /// `DrawContext::text` takes ARGB as vanilla's `GuiGraphics` does: the alpha reaches the
    /// vertices, and fully transparent text draws nothing.
    #[test]
    #[ignore = "daily"]
    fn text_takes_argb_and_skips_transparent_text() {
        use mod_api::DrawContext;
        crate::game::native_entity_refs::tests::with_game(|game| {
            let drawn = |argb: u32| {
                let mut batch = HudBatch::scratch([640, 480]);
                crate::game::host::draw::GameDrawContext::new(game, &mut batch).text(
                    "Hi",
                    [4.0, 4.0],
                    argb,
                    false,
                );
                batch.vertices
            };
            let opaque = drawn(0xFFFF_FFFF);
            let half = drawn(0x80FF_FFFF);
            assert!(!opaque.is_empty());
            assert_eq!(opaque.len(), half.len());
            assert!(opaque.iter().all(|v| v.color >> 24 == 0xFF));
            assert!(half.iter().all(|v| v.color >> 24 == 0x80));
            // RGB alone, as the API took before, is fully transparent now.
            assert!(drawn(0x00FF_FFFF).is_empty());
        });
    }
}

#[cfg(test)]
mod held_break_slot_tests {
    #[test]
    #[ignore = "daily"]
    fn held_durability_retains_the_stack_hand_and_explicit_break_slot() {
        use crate::game::{Hand, execution_role::ExecutionRole, game_tests::tests::loaded_game};
        use horizon_client::{items::ItemStack, motion::PlayerMotion};
        use horizon_core::equipment_slot::EquipmentSlot;
        use horizon_core::geometry::Vec3;
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let mut resources = None;
        let mut game = loaded_game(&mut resources, root, ExecutionRole::IntegratedServer);
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.0, 70.0, 0.0)).unwrap());
        game.set_mode_id(0);
        // Stage an acting guest: break events are queued instead of rendering local crumbs.
        game.lan_acting = Some(1);
        game.hand = Hand::Off;
        let main = ItemStack::new("minecraft:stick", 3);
        game.inventory[game.selected] = Some(main.clone());
        let max = game
            .items()
            .get("minecraft:flint_and_steel")
            .unwrap()
            .max_damage;
        game.offhand = Some(ItemStack::new("minecraft:flint_and_steel", 1));
        game.damage_held_in_slot(1, EquipmentSlot::OffHand);
        assert_eq!(game.offhand.as_ref().unwrap().damage, 1);
        assert!(game.guest_equipment_breaks.is_empty());
        // `hurtAndBreak(1, player, hand.asEquipmentSlot())`: the default
        // break slot is the acting hand's, explicit or not.
        for (explicit, event) in [(true, 48), (false, 48)] {
            game.guest_equipment_breaks.clear();
            let mut tool = ItemStack::new("minecraft:flint_and_steel", 1);
            tool.damage = max - 1;
            game.offhand = Some(tool);
            if explicit {
                game.damage_held_in_slot(1, EquipmentSlot::OffHand);
            } else {
                game.damage_held(1);
            }
            assert!(game.offhand.is_none());
            assert_eq!(game.inventory[game.selected], Some(main.clone()));
            assert_eq!(game.guest_equipment_breaks, [event]);
        }
        // The main hand acting still reports the main-hand slot.
        game.guest_equipment_breaks.clear();
        game.hand = Hand::Main;
        let mut tool = ItemStack::new("minecraft:flint_and_steel", 1);
        tool.damage = max - 1;
        game.inventory[game.selected] = Some(tool);
        game.damage_held(1);
        assert!(game.inventory[game.selected].is_none());
        assert_eq!(game.guest_equipment_breaks, [47]);
        game.inventory[game.selected] = Some(main);
        game.hand = Hand::Off;
        game.set_mode_id(1);
        game.offhand = Some(ItemStack::new("minecraft:flint_and_steel", 1));
        game.damage_held_in_slot(1, EquipmentSlot::OffHand);
        assert_eq!(game.offhand.as_ref().unwrap().damage, 0);
    }
}
