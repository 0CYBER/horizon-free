/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The frame rate this window is about to be held to: Max Framerate after the
    /// inactivity throttle and Battery Mode (260 is unlimited). `focused` is whether the
    /// window has focus, `minimized` whether it is minimised and `in_world` whether a world
    /// is open. A mod may replace `limit` (lower it, raise it up to 260, or set `0` to skip
    /// rendering and presenting this frame); values below `0` keep Horizon's limit.
    pub(in crate::game) fn native_framerate_limit(
        &self,
        focused: bool,
        minimized: bool,
        in_world: bool,
        limit: &mut i32,
    ) {
        self.fire_framerate_limit(focused, minimized, in_world, limit);
    }
    /// Render-thread notification after a resource-pack reload has applied successfully.
    /// Atlas, models, renderer and client caches already refer to the new resources.
    /// Selection/F3+T and server-pack reloads share this point; initial startup does not
    /// (`client_setup` is the once-only moment after the initial load).
    pub(in crate::game) fn native_client_resources_reloaded(&mut self) {
        let phase = self.mod_phase.clone();
        let _reload = phase
            .reloading()
            .expect("client reload notice on its owning thread");
        self.fire_client_resources_reloaded();
    }
    /// The client made a new level for `dimension` (NeoForge's
    /// `LevelEvent.Load` from the `ClientLevel` constructor): on joining a
    /// server, single player's own included, and on changing dimension.
    /// Its chunks come after. When the dimension changes, the old level's
    /// `native_client_level_unload` follows this, as `Minecraft.setLevel`
    /// tells it after the new level is made. Client-side, on the window; the
    /// server's levels have `native_level_load`.
    pub(in crate::game) fn native_client_level_load(&mut self, dimension: &str) {
        self.fire_client_level_load(dimension);
    }
    /// The client dropped its level for `dimension` (`LevelEvent.Unload`
    /// from `Minecraft.setLevel` and `disconnect`): replaced by another
    /// dimension's, or on leaving the server. Once for each
    /// `native_client_level_load`. Not told when the game itself quits.
    /// Client-side.
    pub(in crate::game) fn native_client_level_unload(&mut self, dimension: &str) {
        self.fire_client_level_unload(dimension);
    }
    /// Before an eligible targeted block's selection outline is built.
    /// Cancel skips only the default block highlight, after normal HUD and game-mode gates.
    pub(in crate::game) fn native_block_highlight(
        &self,
        pos: [i32; 3],
        state: BlockStateId,
        partial: f32,
        canceled: &mut bool,
    ) {
        self.fire_block_highlight(pos, state, partial, canceled);
    }
    /// The world frame's local visual sources. Push requests; Horizon validates
    /// and limits them before rendering. Called only while a world is visible.
    pub(in crate::game) fn native_visuals(
        &self,
        rims: &mut Vec<BlockRim>,
        lights: &mut Vec<ColoredLight>,
    ) {
        self.fire_visuals(rims, lights);
    }
    /// At most 32 pairs of already-loaded base and transparent overlay sprites.
    /// Per-pixel alpha in the overlay marks full-bright material, without
    /// illuminating the surrounding block or changing gameplay light.
    pub(in crate::game) fn native_emissive(&self, layers: &mut Vec<(&'static str, &'static str)>) {
        self.fire_emissive(layers);
    }
    /// The world's phases, read-only; `error_text` carries the engine's
    /// own open-failure text, empty otherwise. Server-side. A server loop or final
    /// save failure fires `WorldCloseFailed` with the error text.
    pub(in crate::game) fn native_world_lifecycle(
        &mut self,
        context: &LifecycleContext,
        phase: WorldPhase,
        error_text: &str,
    ) {
        self.fire_world_lifecycle(context, phase, error_text);
    }
    /// After admission, collect once before building and sending this player's recipes.
    /// Reload asks once per online player before their recipes are re-sent; none when empty.
    pub(in crate::game) fn native_datapack_sync(
        &mut self,
        call: mod_api::__private::DatapackSyncCall<'_>,
    ) {
        self.fire_datapack_sync(call);
    }
    /// The server's recipes of `recipe_types` arrived (NeoForge's
    /// `RecipesReceivedEvent`): from now on the recipe helpers
    /// (`native_recipes`, `recipes_of_type`) give the server's recipes
    /// of those types in place of the window's own, so rebuild what you made
    /// of them. It comes after a join, once the window has its player, and
    /// after every `/reload`, on a server whose mods asked for them
    /// (`native_datapack_sync`), single player included; with no types when
    /// the server stopped sending them and the window is back on its own
    /// recipes. A recipe the
    /// window's own recipe book doesn't know has `book_id` -1. Client-side.
    pub(in crate::game) fn native_recipes_received(&mut self, recipe_types: &[String]) {
        self.fire_recipes_received(recipe_types);
    }
    /// The client's recipe book entries have changed (added, replaced, removed, or renumbered),
    /// including on join, on recipe reload, and when recipes arrive from the server.
    /// Fires once per applied book update. Client-side.
    pub(in crate::game) fn native_recipe_book_changed(&mut self) {
        self.fire_recipe_book_changed();
    }
    /// The folders of JSON files native mods read from the data
    /// (`AddServerReloadListenersEvent`): push yours, each a listener id and a
    /// folder under `data/<namespace>/`. Asked at the start of every data load
    /// of a server: a world opening, `/reload`. A folder that leaves
    /// The server is assembling its data tables from the world's data packs
    /// (`ReloadableServerResources`): a world is opening, or `/reload` was
    /// run, and the recipes, tags, loot and advancements are built after
    /// this. Push `(path, bytes)` pack files and they join this load. `path`
    /// is the overlay's key, `<kind>/<namespace>:<path>` without `.json`, over
    /// the kinds the tables read: `recipe/mymod:thing`,
    /// `tags/mymod:block/thing`, `loot_table/…`, `advancement/…`,
    /// `trade_set/…`, `villager_trade/…`, `dialog/…`. A file that isn't JSON
    /// is skipped with a warning. Asked once per load on both paths, so this
    /// is where a mod recomputes them.
    /// Contributed files sit below the world's own data packs: a pack's file
    /// for the same path still overrides a mod's. Server-side (the single
    /// player's integrated server included).
    pub(in crate::game) fn native_data_pack_files(&mut self, files: &mut Vec<(String, Vec<u8>)>) {
        self.fire_data_pack_files(files);
    }
    /// The server is assembling its data tables, as for
    /// `native_data_pack_files` (a world's first open and every `/reload`):
    /// push the data map types your mod registers (NeoForge's
    /// `RegisterDataMapTypesEvent`). A type is an `id` (`mod_id:name`, not in
    /// `minecraft`) for a `registry`, `minecraft:item` or `minecraft:block`
    /// so far. Its values come from the world's data packs'
    /// `data/<mod_id>/data_maps/<registry path>/<name>.json`, and from files
    /// you push through `native_data_pack_files` under the key
    /// `data_maps/<mod_id>:<registry path>/<name>`: `replace`, `values`
    /// (entry ids and `#tags` to JSON values) and `remove`, a newer value
    /// overriding an older. Push a typed map's `DataMap::ty`
    /// and read its values with `ItemKey::data` and `BlockKey::data`. Server-side,
    /// not synced to clients.
    pub(in crate::game) fn native_data_map_types(&mut self, types: &mut Vec<DataMapType>) {
        self.fire_data_map_types(types);
    }
    /// The server is about to open its worlds: nothing of the world is
    /// loaded yet (NeoForge's `ServerAboutToStartEvent`, "called before the
    /// server begins loading anything"). Vanilla's `MinecraftServer.loadLevel`
    /// start. Server-side: the single player server thread once Play is
    /// pressed, a dedicated server once its settings are read. Each is
    /// followed by `native_server_started` or
    /// `native_world_lifecycle`'s `WorldOpenFailed`. `dedicated` tells a dedicated server from the single
    /// player one.
    pub(in crate::game) fn native_server_about_to_start(&mut self, dedicated: bool) {
        self.native_lifecycle.services =
            mod_api::__private::ServerServices::open(crate::game::native_lifecycle::fresh_epoch);
        self.fire_server_about_to_start(dedicated);
    }
    /// Server startup has begun, before play can be accepted.
    pub(in crate::game) fn native_server_starting(&mut self, dedicated: bool) {
        self.fire_server_starting(dedicated);
    }
    /// Server teardown has finished, including the final save if possible.
    pub(in crate::game) fn native_server_stopped(&mut self, dedicated: bool) {
        let _through_stop = self.native_lifecycle.services.stopping();
        self.fire_server_stopped(dedicated);
        self.reset_permission_service();
    }
    /// The server opened its worlds and is about to tick (NeoForge's
    /// `ServerStartedEvent`): every level loaded, no player joined. Where
    /// `WorldOpenReady` fired: the end of the open, before the tick loop.
    pub(in crate::game) fn native_server_started(&mut self, dedicated: bool) {
        self.fire_server_started(dedicated);
    }
    /// The server begins teardown (NeoForge's `ServerStoppingEvent`):
    /// the start of vanilla's `MinecraftServer.stopServer`, with the worlds
    /// still loaded and the players still connected and not yet saved, so a
    /// mod can save its own data or tell them. `native_world_lifecycle`'s
    /// `WorldCloseFinal` follows once the worlds are saved. A server whose loop
    /// fails still fires this before the final save attempt and `native_server_stopped`.
    pub(in crate::game) fn native_server_stopping(&mut self, dedicated: bool) {
        self.fire_server_stopping(dedicated);
    }
    /// The authoritative server tick's phases: `ServerTickStart` before any
    /// level is ticked (NeoForge's `ServerTickEvent.Pre`), `ServerTickEnd`
    /// after the last (`.Post`). Read blocks with `native_server_block`, by
    /// dimension: which level `self.world` holds here is not defined. A paused
    /// pass fires nothing; a frozen world carries `world_running` false except
    /// during a requested step.
    pub(in crate::game) fn native_server_tick(
        &mut self,
        context: &LifecycleContext,
        phase: ServerTickPhase,
    ) {
        self.fire_server_tick(context, phase);
    }
    /// Before an authoritative server level's tick pass. `dimension` is its ID.
    pub(in crate::game) fn native_level_tick_pre(&mut self, level: LevelRef) {
        self.fire_level_tick_pre(level);
    }
    /// After a successful authoritative server level tick pass.
    pub(in crate::game) fn native_level_tick_post(&mut self, level: LevelRef) {
        self.fire_level_tick_post(level);
    }
    /// Before one tick of the End's dragon fight (`EnderDragonFight.tick`). Set `canceled`
    /// to skip the fight tick; the dragon and crystals still tick as entities. Server-side.
    pub(in crate::game) fn native_dragon_fight_tick(
        &mut self,
        level: LevelRef,
        canceled: &mut bool,
    ) {
        self.fire_dragon_fight_tick(level, canceled);
    }
    /// The End's dragon fight entered a respawn stage (`EnderDragonFight.setRespawnStage`
    /// and `respawnDragon`'s start). Server-side.
    pub(in crate::game) fn native_dragon_respawn_stage(
        &mut self,
        level: LevelRef,
        stage: mod_api::DragonRespawnStage,
    ) {
        self.fire_dragon_respawn_stage(level, stage);
    }
    /// An end crystal in the End was destroyed (`EnderDragonFight.onCrystalDestroyed`),
    /// after the fight reacted. Server-side.
    pub(in crate::game) fn native_end_crystal_destroyed(
        &mut self,
        level: LevelRef,
        pos: [f64; 3],
        respawn_crystal: bool,
    ) {
        self.fire_end_crystal_destroyed(level, pos, respawn_crystal);
    }
    /// Before one of vanilla's HUD layers is drawn (`RenderGuiLayerEvent.Pre`):
    /// draw here to put something below the layer, or set `canceled` to hide
    /// it. `layer` is the layer's id, in the order Horizon draws them:
    /// `minecraft:crosshair`, `hotbar`, `effects`, `boss_overlay`,
    /// `vehicle_health` (only riding a mount), `player_health` (the health,
    /// armor, food and air rows, drawn in one pass), `contextual_info_bar` (the
    /// mount's jump bar, the locator bar or the experience bar, with the level
    /// number when the shared HUD status layout permits it), `selected_item_name` or, for
    /// a spectator, `spectator_tooltip`
    /// (the spectator menu's prompt or selected entry), `sleep_overlay`,
    /// `overlay_message` (the action bar), `title`, `scoreboard_sidebar`,
    /// `subtitle_overlay`, `chat` and `tab_list`. A layer F1 hides fires nothing, and the chat
    /// screen draws the focused chat itself, so `chat` is only the unfocused
    /// lines. The camera overlays and the debug screen are not layers here:
    /// they are not drawn in this pass. Draw with `native_fill`, `native_text`
    /// and the sprite helpers; `draw.size()` is the GUI
    /// size. A layer a mod registered (`native_register_gui_layers`) fires this
    /// and `native_gui_layer_post` too, with its own id, in its place among
    /// these.
    pub(in crate::game) fn native_gui_layer_pre(
        &self,
        layer: &str,
        draw: &mut HudBatch,
        canceled: &mut bool,
    ) {
        self.fire_gui_layer_pre(layer, draw, canceled);
    }
    /// After one of vanilla's HUD layers (or after the layer a mod hid), with
    /// the ids of `native_gui_layer_pre`: draw here to put something above
    /// the layer (`RenderGuiLayerEvent.Post`).
    pub(in crate::game) fn native_gui_layer_post(&self, layer: &str, draw: &mut HudBatch) {
        self.fire_gui_layer_post(layer, draw);
    }
    /// `Player.interactOn`: both logical sides answer before entity interaction.
    /// Only the client's own consuming answer stops its hand loop.
    pub(in crate::game) fn native_entity_interact(
        &mut self,
        dimension: &str,
        hand: Hand,
        entity: i32,
        kind: &str,
        stack: Option<&ItemStack>,
        result: &mut Option<mod_api::InteractionResult>,
    ) {
        self.fire_entity_interact(dimension, hand, entity, kind, stack, result);
    }
    /// A player left-clicks the block `state` at `pos`, `face` the face hit
    /// (`[0, 1, 0]` is the top): where `ServerPlayerGameMode.handleBlockBreakAction`
    /// takes a dig's start, after its reach, spawn protection and world border
    /// checks, before `Block.attack` (a note block plays) or a creative break.
    /// Set `canceled` to ignore the click: the block isn't attacked, dug or
    /// broken on the server, and the player's client gets it back (its own
    /// predicted crack still shows to the clicking player). Server-side, for
    /// every player of the world (the helpers read the acting one).
    pub(in crate::game) fn native_left_click_block(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        state: BlockStateId,
        canceled: &mut bool,
    ) {
        self.fire_left_click_block(pos, face, state, canceled);
    }
    /// NeoForge's non-cancellable PlayerTickEvent.Pre on either logical side.
    pub(in crate::game) fn native_player_tick_pre(
        &mut self,
        call: mod_api::__private::PlayerTickPreCall,
    ) {
        self.fire_player_tick_pre(call);
    }
    /// NeoForge's non-cancellable PlayerTickEvent.Post on either logical side.
    pub(in crate::game) fn native_player_tick_post(
        &mut self,
        call: mod_api::__private::PlayerTickPostCall,
    ) {
        self.fire_player_tick_post(call);
    }
    pub(in crate::game) fn native_health_hud(
        &mut self,
        inputs: &mod_api::client::hud_layout::HealthInputs,
        wi: i32,
        hi: i32,
        draws: &mut Option<Vec<GuiDraw>>,
    ) {
        self.fire_health_hud(inputs, wi, hi, draws);
    }
    /// Raw mouse button input on any screen, before dispatch; cancel skips dispatch and Post.
    /// Button/modifiers use the same GLFW encoding as screen hooks. Synthetic clicks skip it,
    /// except a gamepad's over a mod's own screen.
    pub(in crate::game) fn native_mouse_button_pre(
        &mut self,
        button: i32,
        pressed: bool,
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_mouse_button_pre(button, pressed, modifiers, canceled);
    }
    /// An accepted raw button event finished dispatch, including a screen handler's early return.
    pub(in crate::game) fn native_mouse_button_post(
        &mut self,
        button: i32,
        pressed: bool,
        modifiers: u32,
    ) {
        self.fire_mouse_button_post(button, pressed, modifiers);
    }
    /// Gameplay scrolling after accumulation, before hotbar/spectator handling.
    /// `scroll` is scaled x/y, `accumulated` whole x/y steps, `buttons` left/middle/right,
    /// and `cursor` the GUI position. Cancel skips gameplay scrolling.
    pub(in crate::game) fn native_mouse_scrolling(
        &mut self,
        scroll: [f64; 2],
        accumulated: [i32; 2],
        buttons: [bool; 3],
        cursor: [f32; 2],
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_mouse_scrolling(scroll, accumulated, buttons, cursor, modifiers, canceled);
    }
    /// A command typed or clicked in chat, without its slash, before the
    /// server and Horizon's commands see it: set `ran` when the mod ran it.
    pub(in crate::game) fn native_command(&mut self, command: &str, ran: &mut bool) {
        self.fire_command(command, ran);
    }
    /// The client's own commands (`RegisterClientCommandsEvent`), which
    /// `native_command` runs: push a `mod_api::Command` per usage. Asked when a
    /// connection starts and again when the server sends its own tree, so the
    /// chat box colours, completes and lists them as the game's own; a name
    /// the game already has keeps that command's behaviour. A usage may carry
    /// an operator level: below it, the usage is neither completed nor run.
    pub(in crate::game) fn native_register_client_commands(
        &mut self,
        commands: &mut Vec<mod_api::Command>,
    ) {
        self.fire_register_client_commands(commands);
    }
    /// World field of view, after normal calculation and zoom and before projection/Nausea.
    /// Called for world rendering and near-plane overlays; hand/HUD FOV uses its own path.
    /// Only finite values in 1..=179 degrees replace the computed FOV.
    pub(in crate::game) fn native_compute_fov(
        &self,
        partial: f32,
        camera: [f64; 3],
        degrees: &mut f32,
    ) {
        self.fire_compute_fov(partial, camera, degrees);
    }
    /// First-person hand field of view, after normal calculation and before its projection is
    /// made. The world's field of view is `compute_fov`. Not called without a local player.
    /// Only finite values in 1..=179 degrees replace the computed FOV.
    pub(in crate::game) fn native_compute_hand_fov(&self, partial: f32, degrees: &mut f32) {
        self.fire_compute_hand_fov(partial, degrees);
    }
    /// The zoom a native mod asks for, applied while playing (the spyglass's
    /// own view wins): set `zoom` when it is none yet.
    pub(in crate::game) fn native_zoom(&self, zoom: &mut Option<mod_api::Zoom>) {
        self.fire_zoom(zoom);
    }
    /// Computed world fog RGB, after ordinary effects and before upload. Title panoramas skip it.
    /// Only finite RGB components in 0..=1 are accepted; alpha and distances stay unchanged.
    pub(in crate::game) fn native_compute_fog_color(
        &self,
        partial: f32,
        camera: [f64; 3],
        fog_type: mod_api::client::fog::FogType,
        rgb: &mut [f32; 3],
    ) {
        self.fire_compute_fog_color(partial, camera, fog_type, rgb);
    }
    /// Camera submersion fog type (`Camera.getFluidInCamera`), checked before fog and camera
    /// fluid effects are set up. Allows native mods (such as Freecam) to clear underwater,
    /// lava or powder snow submersion by setting `fog_type` to `FogType::Atmospheric`.
    pub(in crate::game) fn native_camera_submersion(
        &self,
        camera: [f64; 3],
        fog_type: &mut mod_api::client::fog::FogType,
    ) {
        self.fire_camera_submersion(camera, fog_type);
    }
    /// Final world fog, after the computed color hook, ordinary calculations and Horizon's fog
    /// option, before upload. Title panoramas skip it. Invalid color or distance values retain the
    /// original whole fog.
    pub(in crate::game) fn native_render_fog(
        &self,
        partial: f32,
        camera: [f64; 3],
        fog_type: mod_api::client::fog::FogType,
        fog: &mut mod_api::client::fog::FogData,
    ) {
        self.fire_render_fog(partial, camera, fog_type, fog);
    }
    /// The camera shake native mods ask for in this frame, `partial` ticks
    /// past the last tick (0 to 1): add your pitch, yaw and roll in degrees
    /// and your offset in blocks, along the camera's right, up and back, to
    /// `shake`, so several mods' shakes add up. Read while playing only;
    /// Horizon scales the sum by Distortion Effects and bounds it
    /// (`native_shake_matrix`).
    pub(in crate::game) fn native_camera_shake(&self, partial: f32, shake: &mut Shake) {
        self.fire_camera_shake(partial, shake);
    }
    /// Final scaled third-person camera distance, before visual-shape collision clipping.
    /// `entity` includes its living scale/distance and optional mount scale/distance.
    /// Only finite requests in 0..=1024 blocks replace the vanilla distance.
    pub(in crate::game) fn native_camera_distance(
        &self,
        partial: f32,
        mirrored: bool,
        entity: &mod_api::client::camera::CameraEntity,
        distance: &mut f32,
    ) {
        self.fire_camera_distance(partial, mirrored, entity, distance);
    }
    /// Whether client mods see the current camera as detached (`Camera.isDetached`).
    pub(in crate::game) fn native_camera_detached(&self, detached: &mut Option<bool>) {
        self.fire_camera_detached(detached);
    }
    /// Change the colours of `biome` (`minecraft:plains`) on this client: the
    /// grass, foliage (leaves, vines), dry foliage (leaf litter) and water
    /// tints, 0xRRGGBB, as its biome file and the colormaps set them. Asked
    /// for every biome when a mod calls `refresh_biome_colors`, which
    /// rebuilds the terrain with them; a season mod answers from its season
    /// and calls that when the season turns. The dark forest's modifier
    /// still applies to the grass set here; the swamp's noise colours
    /// replace it.
    pub(in crate::game) fn native_biome_colors(&self, biome: &str, colors: &mut BiomeColors) {
        self.fire_biome_colors(biome, colors);
    }
    /// Choose this client's music, once a client tick: `music` and `volume`
    /// hold what vanilla chose (`Minecraft.getSituationalMusic` and
    /// `getMusicVolume`: the biome's track, the creative or underwater one, a
    /// boss's, the menu's; None for silence). Set `music` to a track of your
    /// own, a sound event of your content mod's `sounds.json` such as
    /// `Music::new("mymod:music.spring", 1200, 6000, false)` (the delays in
    /// ticks between songs, and whether it cuts off a different song playing),
    /// None to keep vanilla's quiet, or change `volume` (0 to 1) to fade it.
    pub(in crate::game) fn native_music(&self, music: &mut Option<Music>, volume: &mut f32) {
        self.fire_music(music, volume);
    }
    /// The tracks to play over (or instead of) the music on this client,
    /// asked once a client tick: push a `MusicLayer` (a sound event, looped,
    /// and its volume, 0 to 1) for each. A layer eases to a new volume over up
    /// to two seconds, and one left out fades out and stops; layers that
    /// first appear in the same tick start together, so list every stem of a
    /// piece from the start, the silent ones at volume 0, and raise them (a
    /// fuller arrangement as a village grows). Their sound events should be
    /// `stream: true` in `sounds.json`.
    pub(in crate::game) fn native_music_layers(&self, layers: &mut Vec<MusicLayer>) {
        self.fire_music_layers(layers);
    }
    /// The values native mods hand their shader packs in this frame,
    /// `partial` ticks past the last tick (0 to 1): a pack's WGSL reads
    /// them as `frame.mods` (eight `vec4<f32>`). Write the slots your own
    /// pack reads; a mod that bundles its pack as `native-<mod id>` is the
    /// one that pack is for. Asked once a frame while a pack is on; a value
    /// that isn't finite reads as 0 (`native_shader_params_now`).
    pub(in crate::game) fn native_shader_params(&self, partial: f32, params: &mut [[f32; 4]; 8]) {
        self.fire_shader_params(partial, params);
    }
    /// Mod-owned post chains for this world frame, independent of shader pack selection.
    pub(in crate::game) fn native_mod_post_effects(
        &self,
        partial: f32,
        distortion_scale: f32,
        effects: &mut Vec<mod_api::Answered<mod_api::ModPostEffect>>,
    ) {
        self.fire_mod_post_effects(partial, distortion_scale, effects);
    }
    /// The minimap a native mod shows: set `minimap` when it is none yet.
    pub(in crate::game) fn native_minimap(&self, minimap: &mut Option<mod_api::Minimap>) {
        self.fire_minimap(minimap);
    }
    /// Register namespaced NBT component types before content loads.
    pub(in crate::game) fn native_component_types(
        context: &mod_api::RegistrationContext,
        types: &mut Vec<String>,
    ) {
        Self::fire_component_types(context, types);
    }
    /// Blocks this mod adds, declared in code rather than one file each
    /// (NeoForge's `DeferredRegister.Blocks` drained by `RegisterEvent`):
    /// push a `mod_api::Block` per block, the same declaration
    /// a content mod's `data/<id>/horizon/block/<path>.json` holds (a
    /// vanilla `template`, `properties`, `state_properties`, `shapes`...),
    /// with its id in your mod's namespace. It has a block item, as a file's
    /// does, unless `item` is false (`Block::with_item(false)`). They join the content mods' blocks: the one whose
    /// id is that namespace when it is on (your models, textures, loot and
    /// recipes are its files), else one of their own, with the template's
    /// look. Ids, saves and the check that a joining client has the same
    /// blocks are the files' (docs/modding/src/how-to/content-mods.md). Asked once at start, on every
    /// side, before any resource loads: push the same ones every time, from
    /// nothing but your code. Declarations that don't pass the files' checks
    /// are logged and that namespace's are left out.
    pub(in crate::game) fn native_blocks(
        context: &mod_api::RegistrationContext,
        blocks: &mut Vec<mod_api::Block>,
    ) {
        Self::fire_blocks(context, blocks);
    }
    /// Items this mod adds, declared in code (NeoForge's
    /// `DeferredRegister.Items`), as `native_blocks` declares blocks: a
    /// `mod_api::Item` per item, a content mod's
    /// `data/<id>/horizon/item/<path>.json` (a vanilla `template`,
    /// `max_stack_size`, `rarity`, `components`, `crafting_remainder`). A
    /// block's item comes with its block (`item: true`), not from here.
    /// Asked once at start, on every side.
    pub(in crate::game) fn native_items(
        context: &mod_api::RegistrationContext,
        items: &mut Vec<mod_api::Item>,
    ) {
        Self::fire_items(context, items);
    }
    /// File-backed standalone models and bake-time forms, registered before resource loading.
    /// Every resource load rebakes them; dispatch attributes each form to its owning mod.
    pub(in crate::game) fn native_standalone_models(
        context: &mod_api::RegistrationContext,
        models: &mut Vec<String>,
        forms: &mut Vec<mod_api::Answered<mod_api::StandaloneModelForm>>,
    ) {
        Self::fire_standalone_models(context, models, forms);
    }
    /// Entity-context outlines and collisions for vanilla blocks, declared in code as a
    /// `data/<id>/horizon/vanilla_block_shapes/*.json` file declares them. Asked once at
    /// start, on every side, before any resource loads; dispatch names the declaring mod.
    pub(in crate::game) fn native_vanilla_block_shapes(
        context: &mod_api::RegistrationContext,
        shapes: &mut Vec<mod_api::Answered<mod_api::VanillaBlockShapes>>,
    ) {
        Self::fire_vanilla_block_shapes(context, shapes);
    }
    /// The player changed setting `key` of mod `mod_id` on its page in Options > Mods; the new
    /// value is kept already.
    pub(in crate::game) fn native_setting_changed(&mut self, mod_id: &str, key: &str) {
        self.fire_setting_changed(mod_id, key);
    }
    /// The player did `event` on mod `mod_id`'s panel (`panel_items`):
    /// act on it when it is yours.
    pub(in crate::game) fn native_panel_event(&mut self, mod_id: &str, event: &PanelEvent) {
        self.fire_panel_event(mod_id, event);
    }
    /// Whether block `block`'s block entity ticks (`EntityBlock.getTicker`):
    /// set `ticks` when it is yours. Asked for each of the block's states
    /// when a world opens.
    /// Set `ticks` to true to make it tick, and never clear a value an earlier mod or mixin set.
    pub(in crate::game) fn native_block_entity_ticks(&self, block: &str, ticks: &mut bool) {
        self.fire_block_entity_ticks(block, ticks);
    }
    /// A `minecraft:post_attack` effect of a mod's own kind, on a mob a
    /// player's weapon hit: the entry says `enchanted` attacker and `affected`
    /// victim, its `requirements` passed, and its `effect` names a `type` in a
    /// namespace outside `minecraft:`. Told the enchantment id, the kind, the
    /// `effect` payload as a borrowed `Tag`, the level and the mob's id (it may have just died). The
    /// acting player is the one whose weapon carries the enchantment. Each
    /// such entry is told once a hit, and once for each mob a sweep lands on.
    /// A hit on a player, and an entry inside `minecraft:all_of`, aren't told
    /// yet. An unclaimed kind does nothing.
    pub(in crate::game) fn native_enchant_effect(
        &mut self,
        enchantment: &str,
        kind: &str,
        data: &horizon_core::nbt::Tag,
        level: u32,
        victim: u32,
    ) {
        self.fire_enchant_effect(enchantment, kind, data, level, victim);
    }
    /// Block `block`'s registered item slots (`WorldlyContainer`), read from
    /// its per-block declaration when the ticking table is built.
    /// Containers with more than 256 slots are refused because the saved
    /// block-entity item format is byte-indexed; slot numbers past the count
    /// are left out.
    /// Its menu must be one of the supported menus:
    /// `containers::MOD_MENUS` or a content mod's menu type
    /// (`data/<id>/horizon/menu/`) with as many
    /// slots, opens when the block is used (its template must open a menu, as
    /// a chest or a furnace does); another is left out. A mod menu type shows
    /// on Horizon clients through the mod's `native_screen` only.
    pub(in crate::game) fn native_block_entity_container(
        &self,
        block: &str,
        container: &mut Option<ModContainer>,
    ) {
        *container = mod_api::__private::parts_installation::block_container(block);
    }
    /// Block `block`'s registered fluid tanks: each tank's capacity in
    /// millibuckets, the tanks each face reaches, and the tanks a fill may
    /// reach and a drain may take. Read from its per-block declaration when the
    /// ticking table is built; at most 16 tanks, capacities clamped to
    /// 1..=1 000 000, and tank numbers past the count are left out. The tanks'
    /// contents are kept in the entity's saved compound, under `fluids`, and
    /// the fluid helpers below read and write them.
    pub(in crate::game) fn native_block_entity_fluids(
        &self,
        block: &str,
        fluids: &mut Option<ModFluidTanks>,
    ) {
        *fluids = mod_api::__private::parts_installation::block_fluids(block);
    }
    /// Block `block`'s registered energy buffer (`Capabilities.Energy.BLOCK`):
    /// its capacity, the most one insert and one extract moves, and the faces
    /// a fill may come through and a drain may leave by.
    /// Read from its per-block declaration when the ticking
    /// table is built; a capacity under 1 leaves the buffer out, and the
    /// limits are clamped to 0..=capacity. The amount is kept in the entity's
    /// saved compound, as the int `energy`, and the energy helpers below read
    /// and write it.
    pub(in crate::game) fn native_block_entity_energy(
        &self,
        block: &str,
        energy: &mut Option<ModEnergyBuffer>,
    ) {
        *energy = mod_api::__private::parts_installation::block_energy(block);
    }
    /// A consumable's effect of a mod's own kind: the item's `on_consume_effects`
    /// entry is of a type in a namespace of its own, and the loader kept it
    /// for this call. The kind and the definition payload as a borrowed `Tag` are here; the acting
    /// player is the one consuming, and the game's own effects,
    /// sounds, teleports and drops are open. An unclaimed kind does
    /// nothing.
    pub(in crate::game) fn native_consume_effect(
        &mut self,
        kind: &str,
        data: &horizon_core::nbt::Tag,
    ) {
        self.fire_consume_effect(kind, data);
    }
    /// What clients get of the block entity at `pos` in `level` when its `id` is
    /// yours (`BlockEntity.getUpdateTag`): set `tag` to it, read from
    /// `pos`, `level` and `entity` alone. Asked on the server whenever a chunk holding it is
    /// sent and whenever its block changes, on the server thread or, for a
    /// saved chunk sent past the view distance (`lan::far`), another one; a client's copy of the block
    /// entity (made by `native_block_entity` there) merges it into its `nbt`.
    /// Leave it unset to send no tag of yours. A block change puts the one-shot fields of
    /// `ModBlockEntityView::set_client_update_fields` over it, and sends them alone when it is unset.
    pub(in crate::game) fn native_block_entity_update_tag(
        pos: [i32; 3],
        level: LevelRef,
        entity: &ModBlockEntity,
        tag: &mut Option<Compound>,
    ) {
        Self::fire_block_entity_update_tag(pos, level, entity, tag);
    }
    /// Draw the mod block entity at `pos`, of block `block`
    /// (`mymod:machine`), on this client: once a frame while it is in view
    /// (vanilla's `BlockEntityRenderer.submit`: within its view distance, 64 blocks unless
    /// `block_entity_view_distance` says otherwise, its chunk
    /// faded in, and its bounds, `native_block_entity_render_bounding_box`,
    /// in the frustum), when its `id` is yours. `state` is the block's state
    /// (`blockEntity.getBlockState()`: read its `facing` with
    /// `block_state_property`), `entity` holds what the server sent
    /// (`native_block_entity_update_tag`). Add geometry with
    /// `native_draw_quad`, `native_draw_cube`, `native_draw_block` and
    /// `native_draw_item` under `draw`'s pose stack, which starts at the
    /// block's lower north-west corner, in blocks; `draw` also has the partial
    /// tick, the game time and the block's light.
    pub(in crate::game) fn native_block_entity_submit(
        &self,
        pos: [i32; 3],
        block: &str,
        state: BlockStateId,
        entity: &ModBlockEntity,
        draw: &mut BlockEntityDraw,
    ) {
        self.fire_block_entity_submit(pos, block, state, entity, draw);
    }
    /// Where the mod block entity at `pos` draws, for culling
    /// (NeoForge's `getRenderBoundingBox`): `bounds` is min x, y, z then max
    /// x, y, z, in blocks from the block's lower north-west corner. It starts
    /// as the block with a block of margin around it; widen it when your
    /// `native_block_entity_submit` draws further (a tall shaft, a beam), or set an infinite
    /// value for one never frustum-culled (view distance still applies). Asked once a frame for each within its view distance (`block_entity_view_distance`) whose chunk is drawn.
    pub(in crate::game) fn native_block_entity_render_bounding_box(
        &self,
        pos: [i32; 3],
        block: &str,
        state: BlockStateId,
        entity: &ModBlockEntity,
        bounds: &mut [f32; 6],
    ) {
        self.fire_block_entity_render_bounding_box(pos, block, state, entity, bounds);
    }
    /// Icons a mod puts on map `map` each time it is drawn: held, in an
    /// item frame or on the cartography table's screen (a map's pixels are
    /// its own; nothing is saved in the map). Push `mod_api::MapDecoration`s
    /// (an atlas sprite, a position in half map pixels, a rotation, and
    /// whether it shows in a frame and on the screen like vanilla's markers
    /// do); they are drawn after the vanilla ones with the same pose, and a
    /// sprite the atlas lacks is left out. `map.center`, `map.scale` and
    /// `map.dimension` say which blocks the map shows, and
    /// `mod_api::MapDecoration::x` has the formula. Vanilla's decorations are
    /// not passed in. Asked every frame a map is drawn, so keep it cheap.
    /// The client half of `MapDecorationType` and `addDecoration`: a type
    /// registered on the server and saved in the map's data is not here.
    pub(in crate::game) fn native_map_decorations(
        &self,
        map: &mod_api::MapInfo<'_>,
        decorations: &mut Vec<mod_api::MapDecoration>,
    ) {
        self.fire_map_decorations(map, decorations);
    }
    /// A menu opens on this client for block `block`, a mod's: set `screen`
    /// when the block is yours, to lay its screen out (`native_screen_draw`
    /// draws it). The server asks it too: a slot it hides is not in the menu
    /// there either, so shift-clicks never fill it.
    pub(in crate::game) fn native_screen(&self, block: &str, screen: &mut Option<mod_api::Screen>) {
        self.fire_screen(block, screen);
    }
    /// Draw block `block`'s screen at `origin` (its top left, GUI pixels),
    /// over a plain panel with its slots' frames and under the items and
    /// labels, from the menu's data slots `data` (the block entity's `data`
    /// on the server): data slots are 16-bit on the wire as in vanilla (a
    /// bigger value wraps), and `data` is empty until the server's first
    /// values arrive, so read it with `get`. Draw with `native_sprite`, `native_fill` and
    /// `native_text`.
    pub(in crate::game) fn native_screen_draw(
        &self,
        block: &str,
        data: &[i32],
        draw: &mut HudBatch,
        origin: [f32; 2],
    ) {
        self.fire_screen_draw(block, data, draw, origin);
    }
    /// Draw block `block`'s screen at `origin` (GUI pixels), over the plain panel
    /// and under items/labels, from 16-bit wire `data` and optional block `pos`.
    /// Draw with `native_sprite`, `native_fill` and `native_text`.
    pub(in crate::game) fn native_screen_draw_v2(
        &self,
        block: &str,
        data: &[i32],
        draw: &mut HudBatch,
        origin: [f32; 2],
        pos: Option<[i32; 3]>,
    ) {
        self.fire_screen_draw_v2(block, data, draw, origin, pos);
    }
    /// The open screen has drawn itself and its tooltips (`Screen.extractRenderStateWithTooltipAndSubtitles`,
    /// the point of `ScreenEvent.Render.Post`): draw over it with
    /// `native_fill`, `native_sprite` and `native_text`, `screen.rect` being
    /// its container panel (or the whole window) and `screen.id` the screen
    /// it is. Once a frame on the window, never while playing with no screen;
    /// `&self`, so it reads and draws only. The Win and Options screens call
    /// it on their own path, after their drawing.
    ///
    /// The active book or sign editor fires Post at its own render boundary,
    /// including when Pre cancelled. Server dialogs and prompts do not fire
    /// this hook. The title's own screens
    /// (`title`, `world_select`, `world_create`, `multiplayer`…) fire it too,
    /// their `screen.id` from the title state machine and the whole window
    /// their `rect`, and no dialog or prompt over them.
    pub(in crate::game) fn native_screen_render_post(
        &self,
        draw: &mut HudBatch,
        screen: &ScreenView<'_>,
    ) {
        self.fire_screen_render_post(draw, screen);
    }
    /// A mouse button went down over the open screen
    /// (`ScreenEvent.MouseButtonPressed.Pre`, vanilla's
    /// `Screen.mouseClicked`): `screen` is the screen it is, `screen.mouse`
    /// where the pointer is (so there is no position of its own), `button` the
    /// button's GLFW index (0 left, 1 right, 2 middle, 3 back, 4 forward; a
    /// button past those is the platform's own number, which differs between
    /// systems) and `modifiers` GLFW's bits (shift 1, control 2,
    /// alt 4, super 8). Set `canceled` and the press goes no further: no slot,
    /// no screen button, no drag, no hotbar key, no sort or header button.
    ///
    /// It fires before anything the screen does with the press, on the window
    /// only, and while a screen of the game's or the title's is open (Options
    /// and the pack list opened from the title screen count, with no player
    /// and no `menu`; the title's own screens, their
    /// `screen.id` from the title state machine). It does not fire on the
    /// connect and loading screens, nor for server dialogs or prompts.
    /// The active book or sign editor receives it, including clicks routed
    /// there from the controller or keyboard focus. A gamepad's click also
    /// fires it over a mod's own screen; a keyboard-focus click there does not.
    pub(in crate::game) fn native_screen_mouse_button_pressed_pre(
        &self,
        screen: &ScreenView<'_>,
        button: i32,
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_mouse_button_pressed_pre(screen, button, modifiers, canceled);
    }
    /// A mouse button went up over the open screen
    /// (`ScreenEvent.MouseButtonReleased.Pre`, vanilla's
    /// `Screen.mouseReleased`), with the same `screen`, `button` and
    /// `modifiers` as `native_screen_mouse_button_pressed_pre` and fired at
    /// the same point. Set `canceled` and the release goes no further: a
    /// pressed slot keeps what it took and no drag, slider or scrollbar lets
    /// go.
    ///
    /// Cancel a release only when the press it ends was cancelled too: a
    /// release the screen took ends the drag or the scroll it began, as it
    /// does in vanilla, and no guard here un-cancels it. Same screens as the
    /// press; a press that opened another screen ends on that one.
    pub(in crate::game) fn native_screen_mouse_button_released_pre(
        &self,
        screen: &ScreenView<'_>,
        button: i32,
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_mouse_button_released_pre(screen, button, modifiers, canceled);
    }
    /// Before a real held-button movement reaches screen drag handlers.
    /// `screen.mouse` is the current GUI position; `delta` is its GUI-space movement.
    /// Cancel keeps the new cursor position but skips all screen drag handlers.
    pub(in crate::game) fn native_screen_mouse_dragged_pre(
        &self,
        screen: &ScreenView<'_>,
        button: i32,
        delta: [f32; 2],
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_mouse_dragged_pre(screen, button, delta, modifiers, canceled);
    }
    /// Before pointer motion with no button held reaches screen handlers.
    /// `screen.mouse` is the current GUI position; `delta` is its GUI-space movement.
    /// Cancel keeps the new cursor position but skips all screen motion handlers.
    pub(in crate::game) fn native_screen_mouse_moved_pre(
        &self,
        screen: &ScreenView<'_>,
        delta: [f32; 2],
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_mouse_moved_pre(screen, delta, modifiers, canceled);
    }
    /// Pointer motion over the open screen that was not cancelled, for mods
    /// that only observe. `screen.mouse` is the current GUI position; `delta`
    /// is its GUI-space movement.
    pub(in crate::game) fn native_screen_pointer_motion(
        &self,
        screen: &ScreenView<'_>,
        delta: [f32; 2],
        modifiers: u32,
    ) {
        self.fire_screen_pointer_motion(screen, delta, modifiers);
    }
    /// A key went down over the open screen (`ScreenEvent.KeyPressed.Pre`,
    /// vanilla's `Screen.keyPressed`): `screen` is the screen it is, `key`
    /// vanilla's name for the key (`key.keyboard.e`) — a key with no name
    /// fires nothing — `repeat` whether it is
    /// the keyboard's auto-repeat of a held press (Horizon's extra; NeoForge
    /// folds repeats into the event), and `modifiers` GLFW's bits (shift 1,
    /// control 2, alt 4, super 8). Set `canceled` and the press goes no
    /// further: no focus move, no Escape-close, no inventory or hotbar key, no
    /// typing by the key itself.
    ///
    /// It fires for the window's presses and their repeats, and for the
    /// control socket's `key` (a release fires nothing), after the window's
    /// own shortcuts have run — the fullscreen and screenshot keys, the debug
    /// keys and the narrator — and while a screen of the game's or the title's
    /// is open (Options and the pack list opened from the title screen count,
    /// with no player and no `menu`; the title's own). It does
    /// not fire on the connect and loading screens, nor for server dialogs or
    /// prompts. The active book or sign editor receives it. A cancelled press's
    /// release still runs, and its characters
    /// are GLFW's separate char callback and still come; see
    /// `native_screen_char_typed_pre`.
    pub(in crate::game) fn native_screen_key_pressed_pre(
        &self,
        screen: &ScreenView<'_>,
        key: &str,
        repeat: bool,
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_key_pressed_pre(screen, key, repeat, modifiers, canceled);
    }
    /// Before an open screen handles a named key's release (same screen gate as key presses).
    /// Cancel bypasses screen handling; physical keys and mapped keyboard hold/toggle state release.
    pub(in crate::game) fn native_screen_key_released_pre(
        &self,
        screen: &ScreenView<'_>,
        key: &str,
        modifiers: u32,
        canceled: &mut bool,
    ) {
        self.fire_screen_key_released_pre(screen, key, modifiers, canceled);
    }
    /// A character was typed at the open screen
    /// (`ScreenEvent.CharacterTyped.Pre`, vanilla's `Screen.charTyped`):
    /// `screen` is the screen it is, `c` the character, `modifiers` GLFW's
    /// bits (shift 1, control 2, alt 4, super 8), and `field` a copy of the
    /// focused text box. Set `canceled` and that one character never reaches
    /// a text box.
    ///
    /// `field` is `None` with no box focused, and for the boxes that keep
    /// their own validators: Options' and World Options' fields, the game
    /// rules', block editor's and book and sign editors'. The latter can be
    /// read with `ClientHost::editor_overlay`. `cursor` and `highlight` count Unicode
    /// scalar characters, and a character sees the box as the one before it
    /// left it. Change `value`, `cursor` or `highlight` and the box takes the
    /// change, cancelled or not, so cancel to replace the character yourself.
    /// New text goes through the box's own filter and length limit, and what
    /// follows the box (chat suggestions, a search's results, the anvil's
    /// name) follows it. `max_length`, `multiline` and whether `field` is
    /// `None` stay the box's: a change to them does nothing.
    ///
    /// It fires once per printable character of a key press's text and once
    /// per character of the input method's committed text, never for a control
    /// character (Enter, Backspace, Tab, Delete, Escape, a Control letter):
    /// those are keys, and the game reads them as keys, not as text. A key's
    /// characters fire after the key has acted, as GLFW's char callback comes
    /// after its key callback (`KeyboardHandler.charTyped`): `screen` is the
    /// screen open then, so a key that closes the screen (the inventory key)
    /// leaves none to hear its character, where vanilla's closed screen hears
    /// nothing, and one that moves the focus types into the box it moved to.
    /// They fire even when `native_screen_key_pressed_pre` cancelled the press
    /// that carried the text, as NeoForge delivers `CharacterTyped.Pre` for a
    /// cancelled `KeyPressed.Pre`: the characters left reach the text box
    /// without the key's own effects. Cancelling one character drops only that
    /// one. The control socket's `type` fires it too, but not for its `\b`
    /// backspace. Same screens as the key press, and it fires with no text box
    /// focused (there is nothing to take the character then).
    pub(in crate::game) fn native_screen_char_typed_pre(
        &self,
        screen: &ScreenView<'_>,
        c: char,
        modifiers: u32,
        field: &mut Option<mod_api::client::widgets::TextEdit>,
        canceled: &mut bool,
    ) {
        self.fire_screen_char_typed_pre(screen, c, modifiers, field, canceled);
    }
    /// A left or right (`right`) press at `at` (GUI pixels from the screen's
    /// top left, so outside it too) on block `block`'s screen, a mod's, over
    /// no slot: set `button` to a menu button id when it is on one of yours.
    /// Horizon sends it to the server (`ContainerButtonClick`,
    /// `native_menu_button` there) and the press goes no further.
    pub(in crate::game) fn native_screen_click(
        &self,
        block: &str,
        data: &[i32],
        at: [f32; 2],
        right: bool,
        button: &mut Option<i32>,
    ) {
        self.fire_screen_click(block, data, at, right, button);
    }
    /// The tooltip at `at` (as in `native_screen_click`) on block `block`'s
    /// screen, a mod's, over no item: push its lines when it is over
    /// something of yours. Legacy colour codes (§) work.
    pub(in crate::game) fn native_screen_tooltip(
        &self,
        block: &str,
        data: &[i32],
        at: [f32; 2],
        lines: &mut Vec<String>,
    ) {
        self.fire_screen_tooltip(block, data, at, lines);
    }
    /// A player pressed a mod container's button (`clickMenuButton`), on
    /// the server. The block entity is out of the world during the call;
    /// mods may change it and the clicking player's carried stack.
    pub(in crate::game) fn native_menu_button(
        &mut self,
        context: &mod_api::item::menu::MenuButtonContext,
        entity: &mut ModBlockEntity,
        carried: &mut Option<mod_api::ItemStack>,
    ) {
        self.fire_menu_button(context, entity, carried);
    }
    /// A player pressed a mod menu's button (`clickMenuButtonClick`), on the server.
    /// For a block-backed menu, `entity` is `Some` (out of the world during the
    /// call); for a blockless menu, `entity` is `None`. Mods may change `entity`
    /// (when present) and the clicking player's carried stack.
    pub(in crate::game) fn native_menu_button_click(
        &mut self,
        menu: &str,
        context: &mod_api::item::menu::MenuButtonClickContext,
        entity: Option<&mut ModBlockEntity>,
        carried: &mut Option<mod_api::ItemStack>,
    ) {
        self.fire_menu_button_click(menu, context, entity, carried);
    }
    /// A player shift-clicked slot `slot` of the menu of the mod block
    /// entity at `pos` (`AbstractContainerMenu.quickMoveStack`, the method a
    /// Java menu overrides), on the server, before the game's own routing:
    /// move the stack where your block wants it. `slot` is the menu's index:
    /// below `container_slots` it is the block's own slot (`entity.items`),
    /// from there on the player's inventory (27 main slots, then the hotbar).
    /// `stack` is a copy of what the slot holds; take what you move out of
    /// it (put it in `entity.items`, or in another block through its
    /// `ITEMS` capability) and set `handled`: the slot then holds what is
    /// left of `stack` (whatever you wrote to that slot of `entity.items`),
    /// the game's routing is skipped, and the player's client gets the menu
    /// again. Left unhandled, `entity.items` goes back to what it held and
    /// the game moves the stack as for any container; a later mod sees what
    /// an earlier one did to `stack`.
    ///
    /// For a mod container on a vanilla menu type and on a mod menu type,
    /// the left or right button, a slot that holds something and that the
    /// mod's screen shows; not for a spectator or a dead player, a menu no
    /// longer valid, nor during a drag.
    /// Asked once per click, where vanilla asks `quickMoveStack` again while
    /// it keeps moving the same item. The player's state is swapped in, so
    /// `native_acting_player` names them; `entity` is out of the world
    /// during the call, as in `native_menu_button`.
    pub(in crate::game) fn native_menu_quick_move(
        &mut self,
        pos: [i32; 3],
        entity: &mut ModBlockEntity,
        container_slots: usize,
        slot: usize,
        stack: &mut mod_api::ItemStack,
        handled: &mut bool,
    ) {
        self.fire_menu_quick_move(pos, entity, container_slots, slot, stack, handled);
    }
    /// The commands native mods add to the session's tree: push the complete current set.
    /// The vanilla roots dedicated-server mods take over, each named by the mod that pushed it.
    /// Asked with `register_commands`, on a dedicated server only.
    pub(in crate::game) fn native_replace_vanilla_commands(
        &mut self,
        roots: &mut Vec<mod_api::Answered<String>>,
    ) {
        self.fire_replace_vanilla_commands(roots);
    }
    /// Asked at world open before functions compile, on each reload and data pack change,
    /// and after `native_refresh_commands`. No player or hub needs to exist yet; starting
    /// the hub reuses the session registration. Every player's chat box completes them
    /// within their level. A name vanilla has is left out.
    pub(in crate::game) fn native_register_commands(
        &mut self,
        commands: &mut Vec<mod_api::Command>,
    ) {
        self.fire_register_commands(commands);
    }
    /// Execute a parsed mod command with its origin and effective permission.
    pub(in crate::game) fn native_run_mod_command(
        &mut self,
        source: &CommandSource,
        command: &CommandInvocation,
        ran: &mut bool,
    ) {
        self.fire_run_mod_command(source, command, ran);
    }
}
