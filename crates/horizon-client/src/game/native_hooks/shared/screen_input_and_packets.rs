/// The mod screen open on this client: its block if it has one, the key its
/// slots are under, the window id of its menu, the menu's data slots as
/// the server sent them, and what the server sent before the menu opened
/// (`horizon:menu_extra`), when it did.
pub(super) struct OpenNativeScreen {
    pub(super) layout_revision: u64,
    key: Pos,
    window: i32,
    block: Option<String>,
    block_origin: Option<Pos>,
    screen: mod_api::Screen,
    /// The armour column's and the off-hand slot's top left, when the menu declares
    /// `player_equipment` and the screen shows them.
    equipment: [Option<[f32; 2]>; 2],
    slot_icons: Vec<Option<String>>,
    data: Vec<i32>,
    extra: Option<horizon_protocol::menu_extra::Message>,
}

impl OpenNativeScreen {
    /// The block the menu is of: where the server said, else the clicked
    /// block for a legacy server, independently of the slot storage key.
    fn pos(&self) -> Option<[i32; 3]> {
        match &self.extra {
            Some(extra) => extra.pos,
            None => self.block_origin.map(|(x, y, z)| [x, y, z]),
        }
    }
    /// `ContainerSetData`'s short for data slot `id` of window `window`'s
    /// menu: it leaves a value that already has this short, the whole value
    /// `horizon:menu_data` sent before it, and sets any other.
    fn set_short(&mut self, window: i32, id: i16, short: i16) -> bool {
        let whole = usize::try_from(id)
            .ok()
            .and_then(|i| self.data.get(i))
            .is_some_and(|&value| value as i16 == short);
        if window == self.window && whole {
            return true;
        }
        self.set_data(window, id, i32::from(short))
    }
    /// Data slot `id` of window `window`'s menu: false for another window's
    /// (an old or replaced one), which this screen leaves alone.
    fn set_data(&mut self, window: i32, id: i16, value: i32) -> bool {
        if window != self.window {
            return false;
        }
        // A menu's data slot ids are small; a bad one is dropped.
        if let Ok(i @ 0..256) = usize::try_from(id) {
            if self.data.len() <= i {
                self.data.resize(i + 1, 0);
            }
            self.data[i] = value;
        }
        true
    }
}

/// The player as a native mod reads it.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub struct NativePlayer {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Degrees; 0 faces south, 90 west (`Direction.fromYRot`).
    pub yaw: f32,
    pub pitch: f32,
    /// `minecraft:overworld`, `minecraft:the_nether`, `minecraft:the_end`.
    pub dimension: &'static str,
}

pub(crate) use recipe_view::{NativeRecipeLayout, NativeRecipeResult, NativeRecipeView};

/// An item of [`NativeRecipes::items`], by its index there, with a count
/// and the components it has beyond the item's own, in vanilla's item
/// syntax (`[minecraft:potion_contents={potion:"minecraft:swiftness"}]`),
/// or "".
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NativeRecipeStack {
    pub(crate) item: u32,
    pub(crate) count: u32,
    pub(crate) components: String,
}

/// The station a recipe is made at.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativeRecipeKind {
    CraftingShaped,
    CraftingShapeless,
    Smelting,
    Blasting,
    Smoking,
    Campfire,
    Stonecutting,
    Smithing,
    Brewing,
}

/// A recipe of [`NativeRecipes`].
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NativeRecipe {
    /// `minecraft:oak_planks`.
    pub(crate) id: String,
    pub(crate) kind: NativeRecipeKind,
    /// The recipe book's tab (`crafting_building_blocks`, `furnace_food`),
    /// or "".
    pub(crate) category: String,
    /// Recipes the book shows on one button share a group, or "".
    pub(crate) group: String,
    /// A shaped recipe's grid: `slots` holds its cells row by row. 0 for
    /// the other kinds.
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Each slot's stacks, any one of which fits; an empty list is an empty
    /// cell. Cooking and stonecutting: the input. Smithing: the template,
    /// the base, the addition. Brewing: the bottle, the reagent.
    pub(crate) slots: Vec<Vec<NativeRecipeStack>>,
    /// What it makes; several when that varies (a trim on any armour).
    pub(crate) results: Vec<NativeRecipeStack>,
    /// Cooking: game ticks and experience; 0 for the other kinds.
    pub(crate) cooking_time: u32,
    pub(crate) experience: f32,
    /// The recipe book's id for it (one per way the book shows it), as
    /// `known_recipes` lists them; -1 for the kinds the book doesn't
    /// show (campfire, stonecutting, smithing, brewing).
    pub(crate) book_id: i32,
}

/// An item of [`NativeRecipes::items`].
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NativeItem {
    /// `minecraft:diamond`, `<mod>:<path>`.
    pub(crate) id: String,
    /// In the player's language.
    pub(crate) name: String,
    /// Its item tags, without the `#`.
    pub(crate) tags: Vec<String>,
}

/// Every item and recipe the game knows (`native_recipes`): `items` in the
/// registry's order, which each [`NativeRecipeStack::item`] indexes; the
/// recipes are the book's in its order, then campfire, stonecutting,
/// smithing and brewing.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NativeRecipes {
    pub(crate) items: Vec<NativeItem>,
    pub(crate) recipes: Vec<NativeRecipe>,
}

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The single admission point for all toast families. Producers decide the
    /// candidate first; only an accepted candidate is applied to its queue.
    pub(super) fn add_toast(
        &self,
        kind: mod_api::ToastKind,
        title: &mut Text,
        description: &mut Option<Text>,
    ) -> bool {
        // Shared advancement/recipe producers also run on logical servers;
        // only their receiving client owns toast presentation and its hook.
        if self.is_logical_server() {
            return false;
        }
        let mut cancel = false;
        self.native_toast_add(kind, title, description, &mut cancel);
        !cancel
    }

    pub(super) fn add_system_toast(
        &self,
        mut toast: horizon_client::toasts::SystemToast,
    ) -> Option<horizon_client::toasts::SystemToast> {
        self.add_toast(
            mod_api::ToastKind::System,
            &mut toast.title,
            &mut toast.message,
        )
        .then_some(toast)
    }

    pub(super) fn settle_title_toasts(&mut self) {
        // The account fetch may land after the title closed (the player
        // joined first): its social properties apply from here too, not only
        // while a title exists to poll them.
        crate::title::apply_fetched_account_properties();
        self.refresh_chat_abilities();
        let blocked = self.toasts_held() || self.toast_slots_used() & 1 != 0;
        let pending = self.title.as_mut().and_then(|title| {
            title.poll_backup();
            (!blocked).then(|| title.take_pending_toast()).flatten()
        });
        if let Some(toast) = pending.and_then(|toast| self.add_system_toast(toast))
            && let Some(title) = self.title.as_mut()
        {
            title.apply_toast(toast);
        }
    }
    /// The milliseconds a client tick lasts at this frame's clock advance
    /// (`Minecraft.getTickTargetMillis`), as a mod's `tick_target_millis` leaves it. An answer
    /// that is not a finite number above zero keeps the clock's own.
    pub(super) fn tick_target_millis(&self) -> f32 {
        let vanilla = self.clock.tick_target_millis();
        let mut millis = vanilla;
        self.native_tick_target_millis(&mut millis);
        if millis.is_finite() && millis > 0.0 {
            millis
        } else {
            vanilla
        }
    }
    /// The player-health HUD rows, once a frame the HUD draws them
    /// (`HealthHud::layout`, not under F1): `inputs` carries the health,
    /// food, air and vehicle state the layout reads, `wi`/`hi` the screen's
    /// GUI size. A mod that sets `draws` replaces every row — armour,
    /// hearts, food and air are the answer's to give; `bubble_pop_sound`
    /// too.
    /// Nothing set draws Horizon's own.
    /// The hearts the local player's health bar draws (`Gui.HeartType.forPlayer`, then
    /// NeoForge's `PlayerHeartTypeEvent`): poisoned, else withered, else frozen when fully
    /// frozen, else normal, as a mod's `player_heart_type` leaves it. None without a player.
    pub(super) fn player_heart_kind(&mut self) -> Option<mod_api::client::hud_layout::HeartKind> {
        use mod_api::client::hud_layout::HeartKind;
        let p = self.player.as_ref()?;
        let effects = &self.potions.effects;
        let mut kind = if effects.get("poison").is_some() {
            HeartKind::Poisoned
        } else if effects.get("wither").is_some() {
            HeartKind::Withered
        } else if p.is_fully_frozen() {
            HeartKind::Frozen
        } else {
            HeartKind::Normal
        };
        self.native_player_heart_type(&mut kind);
        Some(kind)
    }
    /// Whether a mod listens to screen rendering, widget addition or inspection;
    /// otherwise the render path doesn't need a view.
    pub(super) fn screen_render_listened(&self) -> bool {
        use mod_api::HookId;
        [
            HookId::ScreenRenderPre,
            HookId::ScreenRenderBackground,
            HookId::ScreenRenderForeground,
            HookId::ScreenRenderPost,
            HookId::ScreenWidgets,
            HookId::ScreenControls,
        ]
        .into_iter()
        .any(mod_api::__private::listened)
    }
    /// `Render.Pre`: whether the screen draws. The screen owns its later phases.
    pub(super) fn screen_render_begin(&self, draw: &mut HudBatch, screen: &ScreenView<'_>) -> bool {
        if screen.id == "mod" {
            horizon_client::widgets::begin_screen(|| {
                horizon_client::widgets::ScreenInfo::new(
                    self.native_mod_screen.as_deref().unwrap_or(screen.id),
                    "",
                )
            });
        }
        let mut canceled = false;
        self.native_screen_render_pre(draw, screen, &mut canceled);
        self.screen_state.build.widget_render_canceled.set(canceled);
        !canceled
    }
    /// `Render.Post`, including when Pre cancelled the screen's drawing.
    pub(super) fn screen_render_end(&self, draw: &mut HudBatch, screen: &ScreenView<'_>) {
        let canceled = self
            .screen_state
            .build
            .widget_render_canceled
            .replace(false);
        if canceled {
            self.screen_state.build.clear_drawn_widgets();
        } else {
            self.draw_screen_widgets(draw, screen);
        }
        self.native_screen_render_post(draw, screen);
        self.present_screen_controls(draw, screen, canceled);
    }
    /// The open screen as a native mod sees it (`ScreenView`): its id,
    /// the open menu's type and title, its slot count, and its panel's
    /// rectangle, with the mouse and the partial tick. `screen` is the screen
    /// drawn this frame, which `ScreenView.id` comes from. Borrowed:
    /// nothing is copied per frame.
    pub(super) fn screen_view(&self, batch: &HudBatch, screen: Screen) -> ScreenView<'_> {
        self.screen_view_at(screen, self.screen_rect(batch, screen))
    }

    /// Only the inventory screen renders a server-opened container.
    pub(super) fn screen_menu_name(&self, screen: Screen) -> Option<&str> {
        if screen == Screen::Inventory {
            self.remote_menu_type().filter(|menu| !menu.is_empty())
        } else {
            None
        }
    }

    /// `screen_view` with the panel `rect` the caller is laying out: the
    /// container build tells a mod the panel it is about to draw, not the one
    /// the previous frame drew.
    pub(super) fn screen_view_at(&self, screen: Screen, rect: [f32; 4]) -> ScreenView<'_> {
        ScreenView::from(mod_api::__private::built::ScreenView {
            id: screen.id(),
            menu: self.screen_menu_name(screen),
            title: self
                .remote
                .as_ref()
                .and_then(|r| r.menu_title_snapshot())
                .or_else(|| {
                    self.detached_menu()
                        .and_then(|detached| detached.title_snapshot.as_deref())
                }),
            rect,
            slots: if screen == Screen::Mod {
                0
            } else {
                self.slot_count()
            },
            mouse: self.screen_mouse(),
            partial_tick: self.clock.fraction() as f32,
        })
    }
    /// The title's own screen as a native mod sees it (`ScreenView`):
    /// its id from the title state machine (`title`, `world_select`,
    /// `world_create`, `multiplayer`, `add_server`…), no menu and no menu
    /// title, the whole window as its rectangle and no slots (no menu is
    /// open). None while no title screen is up.
    pub(super) fn title_screen_view(&self, batch: &HudBatch) -> Option<ScreenView<'_>> {
        let title = self.title.as_ref()?;
        Some(ScreenView::from(mod_api::__private::built::ScreenView {
            id: title.mode.id(),
            menu: None,
            title: None,
            rect: [0.0, 0.0, batch.width, batch.height],
            slots: 0,
            mouse: self.screen_mouse(),
            partial_tick: self.clock.fraction() as f32,
        }))
    }
    /// The open screen's container panel in GUI pixels (`screen`'s, the one
    /// this frame draws), or the whole window for a screen with none
    /// (`ScreenView.rect`).
    pub(super) fn screen_rect(&self, batch: &HudBatch, screen: Screen) -> [f32; 4] {
        if screen != Screen::Inventory && screen != Screen::Creative {
            return [0.0, 0.0, batch.width, batch.height];
        }
        // The window the game itself draws (`container_image`): the merchant
        // and the beacon are wider and shifted, creative is its own size.
        let image = self.container_image(batch);
        [
            image.left as f32,
            image.top as f32,
            image.width as f32,
            image.height as f32,
        ]
    }
    /// The Post of a mouse input whose Pre let it through, once the screen's
    /// own handling has run. The screen is the one open then (none, and no
    /// Post, when the input closed it). Nothing is built with no subscriber.
    pub(super) fn screen_mouse_post(&self, post: ScreenMousePost) {
        use mod_api::HookId;
        let hook = match post {
            ScreenMousePost::Button { pressed: true, .. } => HookId::ScreenMouseButtonPressedPost,
            ScreenMousePost::Button { pressed: false, .. } => HookId::ScreenMouseButtonReleasedPost,
            ScreenMousePost::Scroll(_) => HookId::ScreenMouseScrolledPost,
            ScreenMousePost::Drag { .. } => HookId::ScreenMouseDraggedPost,
        };
        if !mod_api::__private::listened(hook) {
            return;
        }
        let Some(screen) = self.screen_view_now() else {
            return;
        };
        let modifiers = super::glfw_modifiers(self.modifiers);
        match post {
            ScreenMousePost::Button {
                button,
                pressed: true,
            } => self.native_screen_mouse_button_pressed_post(&screen, button, modifiers),
            ScreenMousePost::Button {
                button,
                pressed: false,
            } => self.native_screen_mouse_button_released_post(&screen, button, modifiers),
            ScreenMousePost::Scroll(scroll) => {
                self.native_screen_mouse_scrolled_post(&screen, scroll, modifiers)
            }
            ScreenMousePost::Drag { button, delta } => {
                self.native_screen_mouse_dragged_post(&screen, button, delta, modifiers)
            }
        }
    }
    /// Whether a Post of the key `key` over the open screen cancelled it
    /// (`ScreenEvent.KeyPressed.Post` / `KeyReleased.Post`): asked where the
    /// key no screen arm took reaches the game's own key handling, which a
    /// cancel then skips. False with no subscriber, no screen of the hooks'
    /// open, or a key with no vanilla name.
    pub(super) fn screen_key_post(&self, key: KeyCode, pressed: bool, repeat: bool) -> bool {
        let hook = if pressed {
            mod_api::HookId::ScreenKeyPressedPost
        } else {
            mod_api::HookId::ScreenKeyReleasedPost
        };
        if !mod_api::__private::listened(hook) {
            return false;
        }
        let (Some(name), Some(screen)) = (keybinds::key_name(key), self.screen_view_now()) else {
            return false;
        };
        let modifiers = super::glfw_modifiers(self.modifiers);
        let mut canceled = false;
        if pressed {
            self.native_screen_key_pressed_post(&screen, name, repeat, modifiers, &mut canceled);
        } else {
            self.native_screen_key_released_post(&screen, name, modifiers, &mut canceled);
        }
        canceled
    }
    /// `ScreenEvent.CharacterTyped.Post` for each character of `text` that no
    /// text box took.
    fn screen_chars_post(&self, text: &str) {
        if !mod_api::__private::listened(mod_api::HookId::ScreenCharTypedPost) {
            return;
        }
        let Some(screen) = self.screen_view_now() else {
            return;
        };
        let modifiers = super::glfw_modifiers(self.modifiers);
        for c in text.chars() {
            self.native_screen_char_typed_post(&screen, c, modifiers, &mut false);
        }
    }
    /// An ordinary screen or title mode is open in the window, without a
    /// gameplay overlay or a world load. Editors use a separate owner check.
    pub(super) fn screen_hooks_open(&self) -> bool {
        self.renderer.is_some()
            && !self.screen_over_playing()
            && !self.remote_loading()
            && (self.screen != Screen::Playing || self.title.is_some())
    }
    /// The active editor, ordinary screen or title mode as an input hook
    /// sees it. `screen.mouse` is the
    /// pointer the hook's event is at, so a hook takes no position, and
    /// `partial_tick` is the clock's fraction at this event, not a frame's.
    /// The `HudBatch` built here is only what `screen.rect` needs: the
    /// window's GUI scale, no allocation.
    pub(super) fn screen_view_now(&self) -> Option<ScreenView<'_>> {
        if let Some(editor) = self.active_editor_overlay() {
            return self.editor_screen_view_now(editor);
        }
        if !self.screen_hooks_open() {
            return None;
        }
        let renderer = self.renderer.as_ref()?;
        let batch = HudBatch::new(
            [renderer.config.width, renderer.config.height],
            self.settings.gui_scale_inputs(),
        );
        if self.screen != Screen::Playing {
            return Some(self.screen_view(&batch, self.screen));
        }
        self.title_screen_view(&batch)
    }
    /// Whether the key press `key` over the open screen went no further
    /// (`native_screen_key_pressed_pre`): what `handle_window_event` and the
    /// control socket's `key` command both ask before a screen acts on a key.
    /// False when no screen of the hooks' is open, and for a key with no
    /// vanilla name.
    pub(super) fn screen_key_pressed(&self, key: KeyCode, repeat: bool) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ScreenKeyPressedPre) {
            return false;
        }
        let Some(name) = keybinds::key_name(key) else {
            return false;
        };
        let Some(screen) = self.screen_view_now() else {
            return false;
        };
        let mut canceled = false;
        self.native_screen_key_pressed_pre(
            &screen,
            name,
            repeat,
            super::glfw_modifiers(self.modifiers),
            &mut canceled,
        );
        canceled
    }
    /// `native_screen_char_typed_pre` for one character, with the focused
    /// box's edit: what the listeners leave of `field` goes back to the box
    /// before the character does. Whether they cancelled the character.
    fn screen_char_canceled(&mut self, c: char) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ScreenCharTypedPre) {
            return false;
        }
        if let Some(editor) = self.active_editor_overlay() {
            return self
                .editor_screen_view_now(editor)
                .is_some_and(|view| self.editor_char_pre(&view, c));
        }
        if !self.screen_hooks_open() {
            return false;
        }
        let modifiers = super::glfw_modifiers(self.modifiers);
        self.with_focused_text_edit(|game, field| {
            let Some(screen) = game.screen_view_now() else {
                return false;
            };
            let mut canceled = false;
            game.native_screen_char_typed_pre(&screen, c, modifiers, field, &mut canceled);
            canceled
        })
    }
    /// Text on its way to a text box after the open screen's character hooks
    /// (`native_screen_char_typed_pre` per printable character): the cancelled
    /// characters are gone and every other one stays, control characters
    /// included (a text box reads Backspace, Delete and the like as keys).
    /// `None` when none of them is left to type. For a key's text that stays
    /// on the key, which no box with a `field` takes.
    pub(super) fn screen_text_typed(&mut self, text: &str) -> Option<String> {
        screen_text_hooked(text, |c| self.screen_char_canceled(c))
    }
    /// Text into a text box a character at a time (`Screen.charTyped`): each
    /// printable one is offered to `native_screen_char_typed_pre`, and `take`
    /// gets it unless cancelled, before the next is offered. A control
    /// character goes straight to `take`: a text box reads it as a key.
    pub(super) fn screen_text_each(&mut self, text: &str, mut take: impl FnMut(&mut Self, &str)) {
        let mut encoded = [0; 4];
        for c in text.chars() {
            if c.is_control() || !self.screen_char_canceled(c) {
                take(self, c.encode_utf8(&mut encoded));
            }
        }
    }
    /// A key press's characters (`ScreenEvent.CharacterTyped.Pre`, vanilla's
    /// `KeyboardHandler.charTyped`), dispatched once the screen has acted on
    /// the key: GLFW's char callback comes after its key callback, so the
    /// characters go to the screen that is open now — a key that closed the
    /// screen leaves none to hear them, as vanilla's closed screen hears
    /// nothing, and one that moved the focus types into the box it moved to.
    /// Each printable one is offered to `native_screen_char_typed_pre`; the
    /// survivors go to the focused text box, control characters (keys) gone.
    pub(super) fn screen_chars_typed(&mut self, text: Option<&str>) {
        let Some(text) = text else {
            return;
        };
        if !self.screen_hooks_open() {
            return;
        }
        // A held edit modifier makes a shortcut of the key, not text.
        let text = chars_to_type(text, self.types_text());
        self.screen_text_each(&text, |game, c| {
            // `Err` only says no text box of the screen takes the character.
            if game.type_chars_into_screen(c).is_err() {
                game.screen_chars_post(c);
            }
        });
    }
    pub(super) fn observe_client_packet(
        &mut self,
        packet: &horizon_protocol::packets::play::Clientbound,
    ) {
        let heard = mod_api::__private::listened(mod_api::HookId::ClientPacket);
        let body = mod_api::__private::listened(mod_api::HookId::ClientPacketBody);
        if !heard && !body {
            return;
        }
        let view = heard.then(|| client_packet_view(packet));
        if let Some(view) = &view {
            self.native_client_packet(view);
        }
        if body {
            // A metadata listener can disable a body listener. Check after it ran,
            // before cloning even a custom payload if nobody needs the view.
            let id = view.as_ref().map_or_else(
                || packet_type(clientbound_packet_types(), packet.id()),
                |view| &view.id,
            );
            if mod_api::__private::client_packet_body_listened(id) {
                let view = view.unwrap_or_else(|| client_packet_view(packet));
                let mut bytes = body_after_id(&packet.encode());
                self.native_client_packet_body(&view, &mut bytes);
            }
        }
    }
    /// Whether a mod cancelled `packet` on its way to the server (`client_packet_send`).
    /// Builds the packet's view only when a mod listens.
    pub(super) fn client_packet_send_canceled(
        &self,
        packet: &horizon_protocol::packets::play::Serverbound,
    ) -> bool {
        let heard = mod_api::__private::listened(mod_api::HookId::ClientPacketSend);
        let body = mod_api::__private::listened(mod_api::HookId::ClientPacketSendBody);
        if !heard && !body {
            return false;
        }
        let view = serverbound_packet_view(packet);
        let mut canceled = false;
        if heard {
            self.native_client_packet_send(&view, &mut canceled);
        }
        if body && !canceled {
            let mut bytes = body_after_id(&packet.encode());
            self.native_client_packet_send_body(&view, &mut bytes);
        }
        canceled
    }
    /// The living entity an effect decision names: `Some(id)` a mob's
    /// `Entity.getId`, `None` the acting player. `None` when no native
    /// world runs, and the decision falls back to vanilla's.
    pub(super) fn effect_living_ref(&self, entity: Option<i32>) -> Option<LivingRef> {
        let epoch = self.native_lifecycle.epoch()?;
        let id = match entity {
            Some(id) => id as u32,
            None => self.own_entity_id() as u32,
        };
        Some(LivingRef::new(EntityRef::new(epoch, id)))
    }
    /// Deliver what the batch just ticked recorded, in order: `minecart_pass`
    /// to the parts, and the writes a landing or a mid-walk `entity_inside`
    /// contact asked for to the level. A write is skipped when the block at
    /// its position is no longer the state it touched, as vanilla never sees
    /// a stale one. The parts' own `entity_inside` contacts fire mid-walk now,
    /// on the shared inside sweep, not here.
    pub(super) fn drain_entity_inside(&mut self) {
        for contact in horizon_client::block_contact::take_pending() {
            let (state, pos) = match &contact {
                Pending::Landed(landed) => (landed.state, landed.position),
                Pending::MinecartPass(pass) => (pass.state, pass.position),
                Pending::InsideWritten(written) => (written.state, written.position),
            };
            let Some(level) = self.level(self.dim.id()) else {
                continue;
            };
            if self.level_block_state(level, [pos.x, pos.y, pos.z]) != Some(state) {
                continue;
            }
            match contact {
                Pending::MinecartPass(pass) => {
                    if let Some(entity) = u32::try_from(pass.entity)
                        .ok()
                        .and_then(|id| self.entity(id))
                    {
                        self.native_minecart_pass(state, pos, entity);
                    }
                }
                Pending::Landed(landed) => {
                    for write in landed.writes {
                        self.apply_landing_write(level, pos, write);
                    }
                }
                // The mid-walk contacts' own level writes, guarded on the touched
                // state above, as a landing's are.
                Pending::InsideWritten(written) => {
                    for write in written.writes {
                        self.apply_inside_write(level, pos, write);
                    }
                }
            }
        }
    }

    /// Apply one already-validated engine write, at the block the entity landed on.
    /// The original-state guard runs once before the ordered batch, not between writes.
    fn apply_landing_write(
        &mut self,
        level: mod_api::LevelRef,
        pos: BlockPos,
        write: horizon_world::level::LandingWrite,
    ) {
        let at = [pos.x, pos.y, pos.z];
        match write {
            // `Level.setBlockAndUpdate`: flag 3, the neighbours and the clients.
            horizon_world::level::LandingWrite::SetBlock(state) => {
                let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
                let _ = self.level_set_block(level, at, state, flags);
            }
            horizon_world::level::LandingWrite::DestroyBlock { drop } => {
                self.level_destroy_block(level, at, drop, None, false);
            }
            // A write a later API adds that this game does not know is not applied.
            _ => {}
        }
    }
    /// A write an `entity_inside` part asked for, applied as a landing write is: at the
    /// touched block, once the entity's batch has ticked.
    fn apply_inside_write(
        &mut self,
        level: mod_api::LevelRef,
        pos: BlockPos,
        write: horizon_world::level::InsideWrite,
    ) {
        let at = [pos.x, pos.y, pos.z];
        match write {
            horizon_world::level::InsideWrite::SetBlock(state) => {
                let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
                let _ = self.level_set_block(level, at, state, flags);
            }
            horizon_world::level::InsideWrite::DestroyBlock { drop } => {
                self.level_destroy_block(level, at, drop, None, false);
            }
            // A write a later API adds that this game does not know is not applied.
            _ => {}
        }
    }
}
