//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The host's methods both sides share of the `client_view` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait ClientViewHost {
    /// Side: both.
    /// Collision boxes in block-local coordinates with an empty collision context.
    #[access(WorldOnly)]
    fn block_collision(&self, pos: [i32; 3]) -> Vec<[f64; 6]>;
}
/// The client host's methods of the `client_view` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ClientViewClientHost {
    /// Side: client.
    /// Read effective HUD visibility independently of first-person hands.
    #[access(ClientSetup)]
    fn hud_mode(&self) -> HudMode;
    /// Side: client.
    /// When the F3 entry `id` shows (`DebugScreenEntryList.getStatus`): a vanilla entry's id
    /// with or without `minecraft:`, or a mod's (`register_debug_entries`). `Never` for an
    /// id with no entry. API @API:debug_entry_status@.
    #[access(ClientSetup)]
    fn debug_entry_status(&self, id: &str) -> DebugEntryStatus;
    /// Side: client.
    /// Sets when the F3 entry `id` shows and saves it in `debug-profile.json`, as the debug
    /// options screen does (`setStatus`): the player's statuses are custom from then on.
    /// `false`, changing nothing, for an id with no entry. API @API:debug_entry_status@.
    #[access(ClientSetup)]
    fn set_debug_entry_status(&mut self, id: &str, status: DebugEntryStatus) -> bool;
    /// Side: client.
    /// Whether F3 is open with `chart` switched on. API @API:debug_entry_status@.
    #[access(ClientSetup)]
    fn debug_chart_visible(&self, chart: DebugChart) -> bool;
    /// Side: client.
    /// Shows or hides `chart` as its F3 key does: showing one opens F3, and the frame time
    /// and network charts replace each other. API @API:debug_entry_status@.
    #[access(ClientSetup)]
    fn set_debug_chart_visible(&mut self, chart: DebugChart, visible: bool);
    /// Side: client.
    /// Whether F3's debug screen leaves `corner` free this frame for a box `render_gui_post`
    /// places: false for a corner it takes (`DebugScreenOverlay`), both top corners while it
    /// is open (its left and right columns) and a bottom corner while one of its charts is
    /// drawn there. Only F3: read [`Self::hud_mode`] for whether the HUD is drawn at all (F1).
    #[access(ClientSetup)]
    fn native_corner_shown(&self, corner: Corner) -> bool;
    /// Side: client.
    /// Whether the debug overlay will draw this frame (`DebugScreenOverlay.showDebugScreen`):
    /// true when any debug entry is enabled (including always-on entries while F3 is off) and
    /// either the HUD is not hidden or a screen is open.
    #[access(ClientSetup)]
    fn debug_overlay_visible(&self) -> bool;
    /// Side: client.
    /// Select HUD and hand visibility, including after vanilla F1 input handling.
    /// Other first-person hand restrictions and render cancellation still apply.
    #[access(ClientSetup)]
    fn set_hud_mode(&mut self, mode: HudMode);
    /// Side: client.
    /// Which contextual bar the HUD shows above the hotbar now
    /// (`Hud.nextContextualInfoState`): the jump bar while a controlled
    /// jumpable mount is charging or recharging (or whenever one is ridden
    /// and no waypoints are tracked), else the experience bar while
    /// experience changed in the last 100 ticks or an experience-bar pin is
    /// in force, else the locator bar while the server tracks waypoints,
    /// else the experience bar in survival and adventure, else `Empty`.
    /// `Empty` outside a client world. This is the choice the
    /// `minecraft:contextual_info_bar` layer body branches on, pin included,
    /// so a mod painting in `gui_layer_post` can gate on it instead of
    /// re-deriving the choice from the waypoint, mount and experience reads.
    /// It reports the choice, not whether the HUD is drawn: F1 and the other
    /// visibility gates still apply to the drawing.
    #[access(ClientSetup)]
    fn current_contextual_bar(&self) -> ContextualBar;
    /// Side: client.
    /// Pins the experience bar as the contextual bar for as long as the
    /// calling mod keeps the pin, or releases the calling mod's pin with
    /// `false`. While any enabled mod pins it, the experience bar wins over
    /// the locator bar even when no experience changed recently, as if
    /// `Hud.willPrioritizeExperienceInfo` were always true; the level number
    /// draws as it does for the recent-change bar. The pin never beats the
    /// jump bar: while the player controls a jumpable mount the pin is
    /// suppressed and the vanilla choice stands, and it takes effect again
    /// on dismount. It also does nothing where there is no experience bar to
    /// show (creative and spectator keep the locator bar or `Empty`). The
    /// pin changes only which bar wins: experience gain, the 100-tick
    /// recent-change window and the locator bar's own tracking are
    /// untouched, and releasing the last pin returns to the vanilla choice
    /// at once. Each mod holds its own pin, so one mod releasing does not
    /// unpin another's; a disabled mod's pin does not count. Call it from a
    /// tick or setup when the setting changes, not from a draw hook.
    /// Returns `false`, recording nothing, when the call is not a mod's or
    /// not on the client window; `true` means the calling mod's pin state
    /// was recorded, not that the experience bar is the one showing now.
    #[access(ClientSetup)]
    fn set_experience_bar_pinned(&mut self, pinned: bool) -> bool;
    /// Side: client.
    /// Show styled `line` in this client's action bar, replacing the previous overlay
    /// message and restarting its normal 60-tick lifetime. Available while playing,
    /// including from local key callbacks on a remote server; sends nothing to the server.
    /// An invalid component returns [`TextFormError`] without changing the overlay.
    #[access(WorldOnly)]
    fn show_action_bar(&mut self, line: Text) -> Result<(), TextFormError>;
    /// Side: client.
    /// Show styled `title` as this client's title (`Hud.setTitle`), restarting its
    /// fade-in, stay and fade-out timer. One shared slot with the server, as with
    /// [`Self::show_action_bar`]: a server title packet replaces a mod's title and
    /// vice versa. Sends nothing to the server. An invalid component returns
    /// [`TextFormError`] without changing the title.
    #[access(WorldOnly)]
    fn set_title(&mut self, title: Text) -> Result<(), TextFormError>;
    /// Side: client.
    /// Set this client's subtitle (`Hud.setSubtitle`). It shows only under a title
    /// and setting it does not restart the title timer. An invalid component returns
    /// [`TextFormError`] without changing the subtitle.
    #[access(WorldOnly)]
    fn set_subtitle(&mut self, subtitle: Text) -> Result<(), TextFormError>;
    /// Side: client.
    /// Set the title fade times in ticks (`Hud.setTimes`): defaults 10, 70, 20.
    /// A negative value keeps the current time for that part. A title already
    /// showing restarts its timer with the new times. Restoring the defaults is
    /// `set_title_times(10, 70, 20)`.
    #[access(WorldOnly)]
    fn set_title_times(&mut self, fade_in: i32, stay: i32, fade_out: i32);
    /// Side: client.
    /// Clear this client's title and subtitle (`Hud.clearTitles`), whichever of
    /// the server or a mod set them. The fade times stay as set.
    #[access(WorldOnly)]
    fn clear_titles(&mut self);
    /// Side: client.
    /// The window's camera type (`Options.getCameraType`), including its latest pending request.
    #[access(ClientSetup)]
    fn camera_type(&self) -> CameraType;
    /// Side: client.
    /// Request the window's camera type without cycling, also from shared-host callbacks.
    /// The last request wins and [`Self::camera_type`] reports it immediately. Requests before
    /// or during `camera_pose` apply to that frame's camera, FOV and spectator post effects;
    /// later requests apply at the next frame's camera extraction. Explicit pose overrides
    /// remain unchanged when vanilla placement is refreshed. No cycle hook is emitted.
    #[access(WorldOnly)]
    fn set_camera_type(&self, camera_type: CameraType);
    /// Side: client.
    /// Where vanilla put this frame's camera from: the eyes and the third-person distance, for a
    /// mod that places the camera again in `camera_pose` (an eased view). Both are vanilla's for
    /// the player's own angle, before any mod's pose; the distance was clipped along that angle,
    /// so a mod that turns the view far near a wall clips again itself. In `camera_pose` and the
    /// hooks after it in a frame; earlier it is the last frame's. `None` with no world to view.
    #[access(WorldOnly)]
    fn camera_placement(&self) -> Option<CameraPlacement>;
    /// Side: client.
    /// Draw the first-person hand against the view this frame is drawn from. Vanilla turns the
    /// hand by the player's own angle, so a mod's eased or turned view (`camera_pose`) swings it
    /// off screen; with `true` it stays where vanilla shows it, keeping its sway. Ask in
    /// `camera_pose` or `camera_roll`, every frame: each frame starts at `false`. Any mod asking
    /// `true` or `false` replaces the answer. Drawing only: aim, hits and what the server hears
    /// are the player's. The hand still doesn't take `camera_roll`'s roll.
    #[access(WorldOnly)]
    fn set_hand_follows_camera(&self, follows: bool);
    /// Side: client.
    /// The applied client pause state, not whether a pause screen is open.
    #[access(ClientSetup)]
    fn is_paused(&self) -> bool;
    /// Side: client.
    /// The clock of the world this window shows, for client mods: its game
    /// time and time of day as the server last sent them
    /// (`ClientboundSetTimePacket`), advanced each tick between packets; none
    /// on the title screen.
    #[access(ClientSetup)]
    fn clock(&self) -> Option<Clock>;
    /// Side: client.
    /// The client's tick rate state as the server last synchronised it
    /// (`ClientLevel.tickRateManager`: `tickrate`, `isFrozen`, `frozenTicksToRun`).
    /// Readable once a client level exists (from login on, before the player is placed),
    /// and `None` outside a client world: on the title screen, before login, or while
    /// reconfiguring.
    #[access(ClientSetup)]
    fn tick_rate(&self) -> Option<ClientTickRate>;
    /// Side: client.
    /// The saved data of filled map `id` as this client holds it: its centre, scale,
    /// dimension, flags and 128 by 128 packed pixels ([`MapState::colors`]). None outside
    /// a client world, for an id no map has and for a map this client has not received.
    #[access(ClientSetup)]
    fn map_data(&self, id: i32) -> Option<MapState>;
    /// Side: client.
    /// A counter for filled map `id` as this client holds it that changes whenever
    /// the data [`Self::map_data`] returns changes: when the map is created or received,
    /// when its pixels change, and when its flags change. A value is never used again for
    /// other data while the game runs, also not after joining another world or server. None in the same cases as
    /// [`Self::map_data`]. Compare it with the last value you saw and call [`Self::map_data`]
    /// only when it differs, so a mod caching map pixels does not clone them every tick.
    #[access(ClientSetup)]
    fn map_revision(&self, id: i32) -> Option<u64>;
    /// Side: client.
    /// The 62 vanilla map base colours as ARGB integers, indexed by the upper six bits
    /// of each packed pixel in [`MapState::colors`]. Entry 0 is transparent and entries
    /// 1 to 61 are opaque. The lower two bits of a pixel are its shade (0 to 3);
    /// `BlockStates::map_color_rgba` decodes a packed pixel to shaded RGBA bytes.
    #[access(ClientSetup)]
    fn map_palette(&self) -> Vec<u32>;
    /// Side: client.
    /// The first block along the view within `distance` (at most 1024), past the loaded chunks over the distant terrain.
    #[access(ClientSetup)]
    fn raycast(&self, distance: f32) -> Option<Hit>;
    /// Side: client.
    /// The first block along the view within `RAYCAST_MAX`, and its distance.
    #[access(ClientSetup)]
    fn view_hit(&self) -> Option<(f32, Hit)>;
    /// Side: client.
    /// The most recently extracted world frame's camera, if one exists.
    /// During GUI rendering this is the current frame, including bob/spin and FOV.
    #[access(ClientSetup)]
    fn camera(&self) -> Option<Camera>;
    /// Side: client.
    /// World point `at` projected on this frame's screen (`GameRenderer.projectPointToScreen`):
    /// normalised device x and y, -1 to 1 across the screen (x to the right, y up), and depth z
    /// (reversed: nearer is larger). The view is the camera's rotation without bob or spin, as
    /// vanilla's. Unlike vanilla, None for a point behind the camera or a non-finite `at`; also None
    /// outside a world, before extraction, and between render frames. Supported during GUI,
    /// screen and world drawing after camera extraction. In GUI pixels of a [`DrawContext`] of size
    /// `[w, h]`: `((x + 1) / 2 * w, (1 - y) / 2 * h)`.
    #[access(ClientSetup)]
    fn project(&self, at: [f64; 3]) -> Option<[f32; 3]>;
    /// Side: client.
    /// The local player's item use as the client sees it: the hand, ticks used and ticks left
    /// (`isUsingItem`, `getUsedItemHand`, `getTicksUsingItem`, `getUseItemRemainingTicks`).
    /// None when the player uses no item or no client world is open. Sends nothing.
    #[access(ClientSetup)]
    fn local_item_use(&self) -> Option<ItemUse>;
    /// Side: client.
    /// Local attack charge (`Player.getAttackStrengthScale(partial)`), clamped to 0 through 1.
    /// None without a logged-in local player or when `partial` is not finite.
    #[access(ClientSetup)]
    fn local_attack_strength_scale(&self, partial: f32) -> Option<f32>;
    /// Side: client.
    /// Ticks to fully recharge the local player's melee attack at the current main-hand
    /// attack speed (`Player.getCurrentItemAttackStrengthDelay`). None without a logged-in
    /// local player.
    #[access(ClientSetup)]
    fn local_attack_strength_delay(&self) -> Option<f32>;
    /// Side: client.
    /// How far the local player has charged its mount's jump (`LocalPlayer.getJumpRidingScale`),
    /// in `0.0..=1.0`, matching the built-in jump bar. Returns `0.0` when not controlling a
    /// jumpable mount or outside a client world.
    #[access(ClientSetup)]
    fn jump_riding_scale(&self) -> f32;
    /// Side: client.
    /// The local player's sleep timer (`Player.getSleepTimer`): 0 when awake, up to 100
    /// while sleeping, and 100 through 109 during the wake fade. None without a logged-in
    /// local player.
    #[access(ClientSetup)]
    fn local_sleep_timer(&self) -> Option<u32>;
    /// Side: client.
    /// Owned snapshot of the local player's stack in `hand`, including its component patch.
    /// Use [`ItemResource::value`] with the client host to read effective components.
    /// None for an empty hand or without a logged-in local player.
    #[access(ClientSetup)]
    fn local_held_stack(&self, hand: Hand) -> Option<ItemStack>;
    /// Side: client.
    /// Fraction of the held stack's cooldown remaining (`ItemCooldowns.getCooldownPercent`
    /// at partial tick 0), respecting the stack's cooldown group. Returns 0 for an empty
    /// hand or inactive cooldown, and None without a logged-in local player.
    #[access(ClientSetup)]
    fn local_held_cooldown_percent(&self, hand: Hand) -> Option<f32>;
    /// Side: client.
    /// The held item's untranslated description key (`Item.getDescriptionId`), not the
    /// stack's display name. None for an empty hand or without a logged-in local player.
    #[access(ClientSetup)]
    fn local_held_item_translation_key(&self, hand: Hand) -> Option<String>;
    /// Side: client.
    /// Owned snapshot of the local player's stack in the slot recorded for the current use,
    /// with its component patch. None when no stack is in use or without a logged-in local
    /// player. Use [`Self::local_item_use`] for the use timing and hand.
    #[access(ClientSetup)]
    fn local_item_in_use(&self) -> Option<ItemStack>;
    /// Side: client.
    /// Turns the local player's view to `yaw` and `pitch` (degrees), as `setYRot` and `setXRot`
    /// store them: yaw as given (not wrapped; the server wraps it), pitch `% 360` then clamped to
    /// -90..90. The previous-frame angles move by the same amount, as `Entity.turn` does for the
    /// mouse, so the view doesn't jump for a frame. Sends no packet: the game's own player sync of
    /// this client tick sends the look in its one move packet, only while the camera is the player
    /// (the rotation-only packet when riding); a call after that step goes out the next tick.
    /// `NotFinite`, changing nothing, for a NaN or infinite value; `NoWorld` outside a client world.
    #[access(WorldOnly)]
    fn set_local_rotation(&mut self, yaw: f32, pitch: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// Sets the local player's previous-frame view angles (`Entity.yRotO`, `Entity.xRotO`)
    /// directly, as the fields are written: no wrapping or clamping, and the current view
    /// ([`Self::set_local_rotation`]) is unchanged. The rendered model's previous head pitch and
    /// the held lead's previous look follow the same value. `NotFinite`, changing nothing, for
    /// a NaN or infinite value; `NoWorld` outside a client world.
    #[access(WorldOnly)]
    fn set_local_rotation_previous(
        &mut self,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// The local player's body yaw as `[current, previous]`
    /// (`LivingEntity.yBodyRot`, `yBodyRotO`), the body its model turns with; the head turns
    /// against it. `[0.0, 0.0]` while the local body model has not been built yet. None outside
    /// a logged-in client world or without a local player. Sends nothing.
    #[access(ClientSetup)]
    fn local_body_yaw(&self) -> Option<[f32; 2]>;
    /// Side: client.
    /// The yaw of the local player model's head as `[current, previous]`
    /// (`LivingEntity.yHeadRot`, `yHeadRotO`), which
    /// [`PlayersClientHost::set_local_head_yaw`](super::PlayersClientHost::set_local_head_yaw)
    /// sets. The look's yaw twice while the local body model has not been built yet. None
    /// outside a logged-in client world or without a local player. Sends nothing.
    #[access(ClientSetup)]
    fn local_head_yaw(&self) -> Option<[f32; 2]>;
    /// Side: client.
    /// The pitch the local player model's head is drawn with as `[current, previous]`, degrees,
    /// positive down: what
    /// [`PlayersClientHost::set_local_head_pitch`](super::PlayersClientHost::set_local_head_pitch)
    /// set, else the look's (`Entity.getXRot`, `xRotO`). None outside a logged-in client world
    /// or without a local player. Sends nothing.
    #[access(ClientSetup)]
    fn local_head_pitch(&self) -> Option<[f32; 2]>;
    /// Side: client.
    /// The entity the view follows (`Minecraft.getCameraEntity`): the entity a server attached
    /// the camera to, else the local player. None outside a client world.
    #[access(ClientSetup)]
    fn camera_entity(&self) -> Option<EntityRef>;
    /// Side: client.
    /// Each column's height by `heightmap` in the world this window shows
    /// (`LevelReader.getHeight(type, x, z)` on a client level): one above the highest block that
    /// counts on that map, from the blocks the server has sent, none for a column whose chunk this
    /// client does not hold. `Err`, reading nothing, for no client world (the title screen) or more
    /// than 65,536 columns (`MAX_COLUMNS`).
    #[access(WorldOnly)]
    fn client_surface_heights(
        &self,
        columns: &[(i32, i32)],
        heightmap: Heightmap,
    ) -> Result<Vec<Option<i32>>, String>;
    /// Side: client.
    /// The surface of each requested `(x, z)` column, in input order (including repeats).
    /// Uses the same first free Y as `client_surface_heights`; block, biome and light are
    /// read from the client level's retained data at the surface, not from generation.
    /// None for a column whose chunk this client does not hold; never loads a chunk.
    /// `Err` without reading any column if there is no client world or more than 65,536
    /// columns (`MAX_COLUMNS`) were requested.
    #[access(WorldOnly)]
    fn client_surface_columns(
        &self,
        columns: &[(i32, i32)],
        heightmap: Heightmap,
    ) -> Result<Vec<Option<SurfaceColumn>>, String>;
    /// Side: client.
    /// Chunk arrivals, changes and removals in the current client level (including
    /// singleplayer). Each touched key occurs once with its current residency.
    /// Pass None for a full snapshot; a cursor from another level or map, or outside
    /// the retained history, also returns a full snapshot. A stale or unavailable
    /// level handle returns None. Loads nothing.
    #[access(WorldOnly)]
    fn level_chunk_deltas(
        &self,
        level: LevelRef,
        since: Option<ChunkDeltaCursor>,
    ) -> Option<ChunkDeltas>;
    /// Side: client.
    /// For a client mod drawing a map past the loaded chunks: each column's surface as this window's far
    /// terrain (the LOD Distance setting) holds it, whether or not the chunk is loaded. It is the finest
    /// far tile sampled there, so a far column is the reduced surface of a cell up to many blocks wide, and
    /// it comes from wherever the far terrain does (this world's generator, the server's offer, the chunks
    /// kept from earlier visits). None for a column no tile covers yet, and for every
    /// column while far terrain is off or not started; the tiles follow the camera, so a column far from it
    /// can go back to None. Inside the loaded chunks read them instead (`client_surface_heights`): a tile can
    /// lag an edit. `Err`, reading nothing, for no client world (the title screen) or more than 65,536
    /// columns (`MAX_COLUMNS`).
    #[access(WorldOnly)]
    fn client_far_surface(
        &self,
        columns: &[(i32, i32)],
    ) -> Result<Vec<Option<TerrainColumn>>, String>;
    /// Side: client.
    /// Read the CPU footprints of exact far-terrain tiles by `(tile_x, tile_z, level)`.
    /// A tile's world origin is `(tile_x, tile_z) * (16 << level)`; each response
    /// corresponds to one input. `None` means that exact tile is unavailable
    /// or far terrain is off, not that its cells are empty. A ready tile still
    /// covers the terrain the renderer keeps, which can lag live chunk edits.
    /// It does not generate, request, or load anything and never substitutes
    /// another level. Returns `Err` before reading if there is no client
    /// world or more than 256 tiles (65,536 cells) were requested.
    #[access(WorldOnly)]
    fn client_lod_columns(
        &self,
        tiles: &[(i32, i32, u8)],
    ) -> Result<Vec<Option<LodTileFootprint>>, String>;
    /// Side: client.
    /// Points the view at `entity` (`Minecraft.setCameraEntity`), as a server's camera packet
    /// does; the local player's own ref puts it back. True when the view now follows it; false,
    /// with nothing changed, for a stale ref, an entity this window is not shown, or one the
    /// camera cannot follow (only the local player and mobs). While the view is off the player,
    /// the player sends no moves (`LocalPlayer.isControlledCamera`). When the camera entity is
    /// removed, the view returns to the local player. A mod can also release the view by calling
    /// this with the player's ref; this client-only selection does not notify the server.
    #[access(WorldOnly)]
    fn set_camera_entity(&mut self, entity: EntityRef) -> bool;
    /// Side: client.
    /// Whether vanilla's crosshair attack indicator sees a living, alive entity in the current
    /// main-hand attack reach. `true` is the target state; `false` means the crosshair is
    /// not over an attackable living target, there is no client world, or no local player.
    /// This is the same target check the HUD uses for the full attack indicator.
    #[access(ClientSetup)]
    #[game_method(native_crosshair_living)]
    fn crosshair_living(&self) -> bool;
    /// Side: client.
    /// The ordinary block-or-entity pick (Minecraft.hitResult), using the
    /// game's targeting ray, reach and occlusion. None without a client world
    /// or on a miss. Entity hits carry this client level's epoch. Unlike
    /// native_view_hit, this never traces distant terrain.
    #[access(ClientSetup)]
    fn crosshair_target(&self) -> Option<CrosshairTarget>;

    /// Side: client.
    /// A read-only snapshot of the living entity `entity` as this client
    /// holds it: the local player, or an entity the server tracks to this
    /// window, for a Jade or WAILA style tooltip over the crosshair target.
    /// `None` for a stale handle, an entity this client does not track, a
    /// non-living entity (a dragon part included), or outside a client
    /// world. Each field is filled only from state the client already
    /// holds; a field the client was never sent, or that does not apply to
    /// the kind, is `None` in the snapshot, never a seeded default. This
    /// read asks the server for nothing and reveals no untracked entity.
    /// It does not widen `Host::living`: on a client that still resolves
    /// only the local player, because `LivingRef` carries writes and this
    /// snapshot carries none.
    #[access(ClientSetup)]
    fn client_living_snapshot(&self, entity: EntityRef) -> Option<ClientLivingSnapshot>;
    /// Side: client.
    /// The text of the text display `entity`, as this client draws it from the entity data the
    /// server sent (`TextDisplay.getText` with a string's legacy `§` codes applied as colours,
    /// not kept as literal characters): servers use these as holograms. Empty text when the
    /// server sent none (the default). `None` for a stale handle, an entity this client is not
    /// shown, or another kind of entity, and an error for a text deeper than 512 component
    /// nodes. Reads only; asks the server for nothing.
    #[access(ClientSetup)]
    fn client_display_text(&self, entity: EntityRef) -> Result<Option<Text>, TextFormError>;
    /// Side: client.
    /// Current targeting controls. Stale entity overrides are omitted. Reach comes from the
    /// player's vanilla interaction-range attributes, including server and equipment modifiers:
    /// this is the read for the player's block and entity reach.
    #[access(WorldOnly)]
    fn targeting(&self) -> ClientTargeting;
    /// Side: client.
    /// Set the window's targeting controls for subsequent picks. False, without changing any
    /// control, outside a client world or for a stale/self entity. Entity range, item attack
    /// range and (unless enabled here) occlusion are checked again when attacking. This does
    /// not change server reach checks or attack cooldowns. None clears an entity override.
    #[access(WorldOnly)]
    fn set_targeting(&self, targeting: ClientTargeting) -> bool;
    /// Side: client.
    /// Ticks remaining before the local player's next block begins breaking
    /// (`MultiPlayerGameMode.destroyDelay`): 5 after a block breaks (or creative's
    /// instant break), counting down by one per continued-destroy tick, and 0
    /// outside a world.
    #[access(ClientSetup)]
    fn mining_destroy_delay(&self) -> u32;
    /// Side: client.
    /// The invisible and glowing flags of the entity `entity` as the server has synced them to
    /// this client (`Entity.DATA_SHARED_FLAGS_ID`), for telling an invisible armor stand that
    /// carries a label from a visible entity. Only what was sent counts: an invisibility effect
    /// the server does not sync to this client reads as visible. `None` for a stale handle, an
    /// entity this client is not shown (the local player included), or outside a client world.
    #[access(ClientSetup)]
    fn client_entity_flags(&self, entity: EntityRef) -> Option<ClientEntityFlags>;
    /// Side: client.
    /// The jumpable vehicle the local player currently controls
    /// (`LocalPlayer.jumpableVehicle`): a saddled horse, donkey, mule,
    /// skeleton/zombie horse, nautilus, or a saddled camel that is neither
    /// sitting nor in a pose transition (`Camel.canJump`), and only in the
    /// controlling seat. None when not riding a jumpable vehicle or outside a
    /// client world.
    #[access(ClientSetup)]
    fn jumpable_vehicle(&self) -> Option<EntityRef>;
    /// Side: client.
    /// The stack a dropped item entity holds, as this client holds it from the entity data the
    /// server sent (`ItemEntity.getItem`), for a loot HUD. `None` for a stale handle, an entity
    /// this client is not shown, another kind of entity, an empty stack, or a stack this client
    /// cannot read (components it did not negotiate). Reads only; asks the server for nothing.
    #[access(ClientSetup)]
    fn client_item_entity_stack(&self, entity: EntityRef) -> Option<ItemStack>;
    /// Side: client.
    /// Whether the client's locator bar currently tracks any waypoints
    /// (`ClientWaypointManager.hasWaypoints`). False outside a client world.
    #[access(ClientSetup)]
    fn has_waypoints(&self) -> bool;
}
