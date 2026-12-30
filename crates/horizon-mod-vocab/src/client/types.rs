// Types that lived in the API root before the domain split.
use crate::*;

/// The family of a client notification entering the toast queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ToastKind {
    /// An advancement completed by the local player.
    Advancement,
    /// Newly unlocked recipe displays.
    Recipe,
    /// A tutorial hint, including its progress indicator.
    Tutorial,
    /// A system notice, such as narrator status, backups or pack downloads.
    System,
    /// A toast without one of the above families, including now-playing music.
    Other,
    /// A toast a mod added with `ToastsClientHost::add_toast`.
    #[wire(since = 3, absent = Self::Other)]
    Mod,
}

/// What a key did in an `input_key` event (GLFW's `action`: release 0, press 1, repeat 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum KeyAction {
    /// The key was let go.
    Release,
    /// The key went down.
    Press,
    /// The key is held and the operating system repeats it.
    Repeat,
}

/// A snapshot of the client window's modifier keys.
///
/// The bits use GLFW's input-event encoding: shift 1, control 2, alt 4 and super 8.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientModifiers {
    /// Modifier bits in GLFW's input-event encoding.
    pub bits: u32,
}

impl ClientModifiers {
    /// Construct a snapshot from GLFW modifier bits.
    pub fn new(bits: u32) -> Self {
        Self { bits }
    }
    /// Whether shift is held.
    pub fn shift(self) -> bool {
        self.bits & 1 != 0
    }
    /// Whether control is held.
    pub fn control(self) -> bool {
        self.bits & 2 != 0
    }
    /// Whether alt is held.
    pub fn alt(self) -> bool {
        self.bits & 4 != 0
    }
    /// Whether super is held.
    pub fn super_key(self) -> bool {
        self.bits & 8 != 0
    }
}

/// A vanilla key mapping as the client holds it (`ClientHost::mapping`).
#[derive(Clone, Debug)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct KeyMapping {
    /// Whether it is held (`KeyMapping.isDown`).
    pub down: bool,
    /// The name of the key it is bound to, as Controls shows it (`KeyMapping.getTranslatedKeyMessage`).
    pub label: Text,
}

/// Why `ClientHost::set_mapping_down` or `ClientHost::click_mapping` refused a mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MappingError {
    /// No player is in a world.
    NoWorld,
    /// No vanilla mapping has this name.
    Unknown {
        /// The name asked for.
        key: String,
    },
    /// A vanilla mapping a player does not play with: one outside the movement, gameplay and
    /// inventory categories (`key.screenshot`, `key.fullscreen`, `key.chat`...).
    NotGameplay {
        /// The name asked for.
        key: String,
    },
}

/// Identity and count of a nonempty stack in the client's container prediction.
/// Component hashes are intentionally not exposed.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct PredictedClickStack {
    /// Namespaced item name from the connection registry, or `None` for an unknown id.
    pub item: Option<String>,
    /// The exact count sent in the prediction.
    pub count: i32,
}

impl PredictedClickStack {
    /// Construct the identity and count of a predicted stack.
    pub fn new(item: Option<String>, count: i32) -> Self {
        Self { item, count }
    }
}

/// The local prediction sent for one container click, not the server's reply.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ContainerClickSnapshot {
    /// The wire container id; `0` is the player's own inventory.
    pub container: i32,
    /// The wire state id (menu revision) the click answers.
    pub state: i32,
    /// The clicked menu slot, or `-999` for a click outside the window.
    pub slot: i16,
    /// The wire button, whose meaning depends on the input type.
    pub button: i8,
    /// The wire input ordinal: pickup (0), quick move (1), swap (2), clone (3),
    /// throw (4), quick craft (5), or pickup all (6).
    pub input: i32,
    /// Changed menu slots in wire order, with their stacks after this click.
    /// `None` for a slot means it was emptied.
    pub changed: Vec<(i16, Option<PredictedClickStack>)>,
    /// The stack on the cursor after the click, or `None` if empty.
    pub carried: Option<PredictedClickStack>,
}

impl ContainerClickSnapshot {
    /// Construct a snapshot of one outgoing click.
    pub fn new(
        container: i32,
        state: i32,
        slot: i16,
        button: i8,
        input: i32,
        changed: Vec<(i16, Option<PredictedClickStack>)>,
        carried: Option<PredictedClickStack>,
    ) -> Self {
        Self {
            container,
            state,
            slot,
            button,
            input,
            changed,
            carried,
        }
    }
}

/// The metadata of a server play packet observed by `Hooks::client_packet`.
///
/// Fields beyond the type id are exposed only for custom payloads. This is
/// plain mod API data, not the game's decoded protocol enum.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientPacket {
    /// The protocol type, such as `minecraft:ping` or `minecraft:custom_payload`.
    /// An id outside the protocol's packet table is reported as `horizon:unknown`.
    pub id: Identifier,
    /// The channel and bytes of a custom payload; `None` for other packet types.
    pub custom_payload: Option<ClientPayload>,
}

impl ClientPacket {
    /// Construct packet metadata with an optional custom payload.
    pub fn new(id: Identifier, custom_payload: Option<ClientPayload>) -> Self {
        Self { id, custom_payload }
    }
}

/// The channel and uninterpreted bytes of a server custom payload.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientPayload {
    /// The namespaced plugin channel, exactly as received.
    pub channel: String,
    /// The payload bytes, without the packet id or channel prefix.
    pub data: Vec<u8>,
}

impl ClientPayload {
    /// Construct a custom payload without interpreting its bytes.
    pub fn new(channel: String, data: Vec<u8>) -> Self {
        Self { channel, data }
    }
}

/// Camera values from the most recently extracted world frame.
#[derive(Clone, Debug)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct Camera {
    /// The camera position in blocks (x, y, z).
    pub position: [f64; 3],
    /// The eye height above the position, in blocks.
    pub eye_height: f32,
    /// The fraction of the current tick elapsed, 0 to 1.
    pub partial_tick: f32,
    /// The horizontal rotation in degrees.
    pub yaw: f32,
    /// The vertical rotation in degrees; negative looks up.
    pub pitch: f32,
    /// The vertical field of view in degrees.
    pub fov_degrees: f32,
    /// The near clip distance in blocks.
    pub near: f32,
    /// The far clip distance in blocks.
    pub far: f32,
    /// Camera-relative view matrix in column-major order.
    pub view: [f32; 16],
    /// Reversed-Z projection matrix in column-major order.
    pub projection: [f32; 16],
    /// The id of the dimension drawn, such as `minecraft:overworld`.
    pub dimension: String,
}

/// A snapshot of the client's input preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientInputOptions {
    /// Mouse sensitivity, normally between 0 and 1.
    pub sensitivity: f32,
    /// Whether horizontal mouse movement is inverted.
    pub invert_x: bool,
    /// Whether vertical mouse movement is inverted.
    pub invert_y: bool,
    /// Multiplier applied to mouse wheel movement.
    pub mouse_wheel_sensitivity: f32,
    /// Whether scroll input is reduced to discrete steps.
    pub discrete_scroll: bool,
    /// Whether crouching toggles instead of requiring a held key.
    pub toggle_crouch: bool,
    /// Whether sprinting toggles instead of requiring a held key.
    pub toggle_sprint: bool,
    /// Whether automatic jumping is enabled.
    pub auto_jump: bool,
}

/// A snapshot of the client's graphics preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientGraphicsOptions {
    /// Field of view in degrees, 30 to 110.
    pub fov: f32,
    /// Render distance in chunks.
    pub render_distance: i32,
    /// Simulation distance in chunks.
    pub simulation_distance: i32,
    /// Brightness, 0 to 1.
    pub brightness: f32,
    /// Frame rate limit; 260 means unlimited.
    pub max_fps: u32,
    /// Whether vertical sync is on.
    pub vsync: bool,
    /// Whether the window is fullscreen.
    pub fullscreen: bool,
    /// Whether the view bobs while walking.
    pub view_bobbing: bool,
    /// Whether smooth lighting is on.
    pub smooth_lighting: bool,
    /// Particle setting: 0 all, 1 decreased, 2 minimal.
    pub particles: u8,
    /// Entity distance scale.
    pub entity_distance: f32,
    /// Biome blend radius.
    pub biome_blend: i32,
}

/// A snapshot of the client's GUI and accessibility preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientGuiOptions {
    /// Requested GUI scale; 0 means automatic.
    pub gui_scale: u32,
    /// Attack indicator: 0 off, 1 crosshair, 2 hotbar.
    pub attack_indicator: u8,
    /// Whether the main hand is the left one.
    pub main_hand_left: bool,
    /// Whether the debug screen shows reduced information.
    pub reduced_debug_info: bool,
    /// Current `advancedItemTooltips` preference, toggled with F3+H.
    /// This is the user's preference, independent of a tooltip request's advanced flag.
    pub advanced_item_tooltips: bool,
    /// Whether the high contrast resource pack is on.
    pub high_contrast: bool,
    /// Whether subtitles are shown.
    pub show_subtitles: bool,
    /// Multiplier for how long subtitles and toasts stay.
    pub notification_display_time: f32,
    /// Opacity of the background behind text, 0 to 1.
    pub text_background_opacity: f32,
    /// Whether the text background opacity option applies only to chat (`backgroundForChatOnly`).
    #[wire(since = 3, absent = true)]
    pub background_for_chat_only: bool,
    /// Menu background blur radius.
    pub menu_blur: i32,
}

impl ClientGuiOptions {
    /// Vanilla `Options.getBackgroundOpacity`: `default_opacity` when
    /// `background_for_chat_only` is on, otherwise `text_background_opacity`.
    pub fn background_opacity(&self, default_opacity: f32) -> f32 {
        if self.background_for_chat_only {
            default_opacity
        } else {
            self.text_background_opacity
        }
    }

    /// Vanilla `Options.getBackgroundColor(float)`: [`Self::background_opacity`]
    /// as the alpha channel of an ARGB black.
    pub fn background_color(&self, default_opacity: f32) -> u32 {
        let a = self.background_opacity(default_opacity);
        let alpha = (a * 255.0).floor() as i32 as u32 & 0xFF;
        alpha << 24
    }
}

/// A snapshot of the client's chat preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientChatOptions {
    /// Which chat is shown: 0 all, 1 commands only, 2 hidden.
    pub visibility: u8,
    /// Whether colours in chat show.
    pub colors: bool,
    /// Whether links in chat are clickable.
    pub links: bool,
    /// Raw `chatOpacity` preference, 0 to 1; text opacity is `value * 0.9 + 0.1`.
    /// Background opacity is [`ClientGuiOptions::text_background_opacity`].
    pub opacity: f32,
    /// Chat scale.
    pub scale: f32,
    /// Chat width, 0 to 1 of its range.
    pub width: f32,
    /// Chat height while the chat is open, 0 to 1 of its range.
    pub height_focused: f32,
    /// Chat height while the chat is closed, 0 to 1 of its range.
    pub height_unfocused: f32,
    /// Chat line spacing.
    pub line_spacing: f32,
    /// Seconds between player chat messages showing.
    pub delay: f64,
}

/// A snapshot of the client's audio preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientAudioOptions {
    /// Master volume, 0 to 1.
    pub master_volume: f32,
}

/// A resource pack the player has, as the Resource Packs screen knows it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ResourcePackInfo {
    /// The pack's id: `vanilla`, `file/<name>` for a pack of the player's own, `mod/<location>`
    /// for a mod's, `server/...` for one a server sent.
    pub id: String,
    /// Its name on the screen.
    pub title: crate::Text,
    /// The description in its `pack.mcmeta`.
    pub description: crate::Text,
    /// Whether it is on.
    pub enabled: bool,
    /// Whether it is always on (vanilla's own, a server's, a mod's always-active pack).
    pub required: bool,
    /// Whether it was made for this version of the game.
    pub compatible: bool,
    /// Whether the screen leaves it out ([`crate::PackRegistration::hidden`]).
    pub hidden: bool,
}

impl ResourcePackInfo {
    /// A compatible pack that is off, neither required nor hidden. Assign the other fields to
    /// change that.
    pub fn new(id: impl Into<String>, title: crate::Text, description: crate::Text) -> Self {
        Self {
            id: id.into(),
            title,
            description,
            enabled: false,
            required: false,
            compatible: true,
            hidden: false,
        }
    }
}

/// A client option that [`crate::ClientHost::set_client_option`] can change.
///
/// Each variant names one field of the option snapshots above. The value type is
/// fixed per variant: bool options take [`ClientOptionValue::Bool`], integer
/// options [`ClientOptionValue::Int`], decimal options [`ClientOptionValue::Float`],
/// and [`Self::MainHand`] takes [`ClientOptionValue::Text`] (`"left"` or `"right"`).
// exhaustive: the game matches every option to its options.txt key, so a new variant must fail to compile there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum ClientOption {
    /// Mouse sensitivity, normally between 0 and 1.
    Sensitivity,
    /// Whether horizontal mouse movement is inverted.
    InvertX,
    /// Whether vertical mouse movement is inverted.
    InvertY,
    /// Multiplier applied to mouse wheel movement.
    MouseWheelSensitivity,
    /// Whether scroll input is reduced to discrete steps.
    DiscreteScroll,
    /// Whether crouching toggles instead of requiring a held key.
    ToggleCrouch,
    /// Whether sprinting toggles instead of requiring a held key.
    ToggleSprint,
    /// Whether automatic jumping is enabled.
    AutoJump,
    /// Field of view in degrees, 30 to 110.
    Fov,
    /// Render distance in chunks.
    RenderDistance,
    /// Simulation distance in chunks.
    SimulationDistance,
    /// Brightness, 0 to 1.
    Brightness,
    /// Frame rate limit; 260 means unlimited.
    MaxFps,
    /// Whether vertical sync is on.
    Vsync,
    /// Whether the window is fullscreen.
    Fullscreen,
    /// Whether the view bobs while walking.
    ViewBobbing,
    /// Whether smooth lighting is on.
    SmoothLighting,
    /// Particle setting: 0 all, 1 decreased, 2 minimal.
    Particles,
    /// Entity distance scale.
    EntityDistance,
    /// Biome blend radius.
    BiomeBlend,
    /// Requested GUI scale; 0 means automatic.
    GuiScale,
    /// Attack indicator: 0 off, 1 crosshair, 2 hotbar.
    AttackIndicator,
    /// Which hand is the main one; `"left"` or `"right"`.
    MainHand,
    /// Whether the debug screen shows reduced information.
    ReducedDebugInfo,
    /// Whether advanced item tooltips are on.
    AdvancedItemTooltips,
    /// Whether the high contrast resource pack is on.
    HighContrast,
    /// Whether subtitles are shown.
    ShowSubtitles,
    /// Multiplier for how long subtitles and toasts stay.
    NotificationDisplayTime,
    /// Opacity of the background behind text, 0 to 1.
    TextBackgroundOpacity,
    /// Whether the text background opacity option applies only to chat.
    BackgroundForChatOnly,
    /// Menu background blur radius.
    MenuBlur,
    /// Which chat is shown: 0 all, 1 commands only, 2 hidden.
    ChatVisibility,
    /// Whether colours in chat show.
    ChatColors,
    /// Whether links in chat are clickable.
    ChatLinks,
    /// Raw `chatOpacity` preference, 0 to 1.
    ChatOpacity,
    /// Chat scale.
    ChatScale,
    /// Chat width, 0 to 1 of its range.
    ChatWidth,
    /// Chat height while the chat is open, 0 to 1 of its range.
    ChatHeightFocused,
    /// Chat height while the chat is closed, 0 to 1 of its range.
    ChatHeightUnfocused,
    /// Chat line spacing.
    ChatLineSpacing,
    /// Seconds between player chat messages showing.
    ChatDelay,
    /// Master volume, 0 to 1.
    MasterVolume,
}

/// The value for one [`ClientOption`].
// exhaustive: the game matches every value shape, so a new shape must fail to compile there.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub enum ClientOptionValue {
    /// A switch.
    Bool(bool),
    /// A whole number, including the numbered choices some options use.
    Int(i32),
    /// A decimal number.
    Float(f64),
    /// A named choice, such as a main hand.
    Text(String),
}

/// Why [`crate::ClientHost::set_client_option`] refused a change.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientOptionError {
    /// The value has the wrong type, is outside the option's range, or is not
    /// one of its choices; the option keeps its previous value.
    Refused(ClientOption, String),
    /// The option cannot change while the game is running.
    RestartOnly(ClientOption),
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// Borrowed humanoid inputs at arm-pose extraction, shared by players and mobs.
/// Poses are in main/off-hand order, before listeners answer; item declarations
/// are already included. Model-specific animation may subsequently adjust the arms.
// exhaustive: the engine builds this read-only view
pub struct HumanoidRenderState<'a> {
    /// Stack held in the main hand; empty stacks are absent.
    pub main_hand: Option<&'a ItemStack>,
    /// Stack held in the off hand; empty stacks are absent.
    pub off_hand: Option<&'a ItemStack>,
    /// Whether the entity's main arm is its left arm.
    pub main_arm_left: bool,
    /// Hand currently using an item, absent when no item is in use.
    pub use_hand: Option<Hand>,
    /// Elapsed item-use ticks at extraction.
    pub ticks_using_item: i32,
    /// Animation of the item currently being used.
    pub use_animation: UseAnimation,
    /// Selected main-hand pose before any hook answers.
    pub main_arm_pose: ArmPose,
    /// Selected off-hand pose before any hook answers.
    pub off_arm_pose: ArmPose,
    /// Whether the entity is currently swinging (`LivingEntity.isSwinging`), not the
    /// interpolated animation; both hands see the same flag from the first tick of
    /// a swing.
    pub is_swinging: bool,
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// Context and adjustable pose for a first-person hand render.
///
/// Translation is in blocks and rotation is in degrees (pitch, yaw, roll).
/// The renderer applies the transform before the ordinary hand and item poses.
// exhaustive: the game builds it with a literal; mods only read it
pub struct HandRender<'a> {
    /// The UUID of the player whose hand is drawn.
    pub player: u128,
    /// The network id of that player.
    pub player_entity_id: i32,
    /// Which hand is drawn.
    pub hand: Hand,
    /// The stack shown in the hand; `None` for the empty main-hand arm.
    pub stack: Option<&'a ItemStack>,
    /// The fraction of the current tick elapsed, 0 to 1.
    pub partial: f32,
    /// The player pitch interpolated for this frame, in degrees.
    pub interpolated_pitch: f32,
    /// The swing progress, 0 to 1.
    pub swing: f32,
    /// The inverse equip height, including the swap animation scale.
    pub equip: f32,
    /// Vanilla packed light at the eyes (`LightCoordsUtil.pack`: block << 4 | sky << 20).
    pub packed_light: u32,
    /// A mod-set offset in blocks; applied before the hand is drawn.
    pub translation: [f32; 3],
    /// A mod-set rotation as pitch, yaw and roll in degrees.
    pub rotation: [f32; 3],
    /// A mod-set uniform scale; 1 leaves the size alone.
    pub scale: f32,
}

/// Context for a player tuning a note block.
#[derive(Clone, Copy, Debug)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct NoteBlockChange {
    /// The level the note block is in.
    pub dimension: LevelDimension,
    /// The note block's position.
    pub pos: BlockPos,
    /// The block's instrument before tuning.
    pub instrument: NoteInstrument,
    /// The note before tuning, in the range 0 through 24.
    pub old_note: i32,
}

/// A note block's instrument (`NoteBlockInstrument`), for `note_block_play`,
/// in the `instrument` property's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum NoteInstrument {
    /// The harp, over most blocks.
    Harp,
    /// The bass drum, over stone.
    Basedrum,
    /// The snare drum, over sand and gravel.
    Snare,
    /// The clicks, over glass.
    Hat,
    /// The double bass, over wood.
    Bass,
    /// The flute, over clay.
    Flute,
    /// The bell, over a gold block.
    Bell,
    /// The guitar, over wool.
    Guitar,
    /// The chime, over packed ice.
    Chime,
    /// The xylophone, over a bone block.
    Xylophone,
    /// The iron xylophone, over an iron block.
    IronXylophone,
    /// The cow bell, over soul sand.
    CowBell,
    /// The didgeridoo, over a pumpkin.
    Didgeridoo,
    /// The bit, over an emerald block.
    Bit,
    /// The banjo, over hay.
    Banjo,
    /// The pling, over glowstone.
    Pling,
    /// The trumpet, over a copper block.
    Trumpet,
    /// The trumpet, over an exposed copper block.
    TrumpetExposed,
    /// The trumpet, over an oxidized copper block.
    TrumpetOxidized,
    /// The trumpet, over a weathered copper block.
    TrumpetWeathered,
    /// A zombie's sound, over a zombie head.
    Zombie,
    /// A skeleton's sound, over a skeleton skull.
    Skeleton,
    /// A creeper's sound, over a creeper head.
    Creeper,
    /// The ender dragon's sound, over a dragon head.
    Dragon,
    /// A wither skeleton's sound, over its skull.
    WitherSkeleton,
    /// A piglin's sound, over a piglin head.
    Piglin,
    /// The sound set by a player head's own note block sound.
    CustomHead,
}

impl NoteInstrument {
    /// Every instrument, in the `instrument` property's order.
    pub const ALL: [Self; 27] = {
        use NoteInstrument::*;
        [
            Harp,
            Basedrum,
            Snare,
            Hat,
            Bass,
            Flute,
            Bell,
            Guitar,
            Chime,
            Xylophone,
            IronXylophone,
            CowBell,
            Didgeridoo,
            Bit,
            Banjo,
            Pling,
            Trumpet,
            TrumpetExposed,
            TrumpetOxidized,
            TrumpetWeathered,
            Zombie,
            Skeleton,
            Creeper,
            Dragon,
            WitherSkeleton,
            Piglin,
            CustomHead,
        ]
    };
    /// The `instrument` property's value (`harp`, `cow_bell`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Harp => "harp",
            Self::Basedrum => "basedrum",
            Self::Snare => "snare",
            Self::Hat => "hat",
            Self::Bass => "bass",
            Self::Flute => "flute",
            Self::Bell => "bell",
            Self::Guitar => "guitar",
            Self::Chime => "chime",
            Self::Xylophone => "xylophone",
            Self::IronXylophone => "iron_xylophone",
            Self::CowBell => "cow_bell",
            Self::Didgeridoo => "didgeridoo",
            Self::Bit => "bit",
            Self::Banjo => "banjo",
            Self::Pling => "pling",
            Self::Trumpet => "trumpet",
            Self::TrumpetExposed => "trumpet_exposed",
            Self::TrumpetOxidized => "trumpet_oxidized",
            Self::TrumpetWeathered => "trumpet_weathered",
            Self::Zombie => "zombie",
            Self::Skeleton => "skeleton",
            Self::Creeper => "creeper",
            Self::Dragon => "dragon",
            Self::WitherSkeleton => "wither_skeleton",
            Self::Piglin => "piglin",
            Self::CustomHead => "custom_head",
        }
    }
}

/// The mixer group a sound plays on (`SoundSource`), in vanilla's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SoundSource {
    /// The master volume, which scales every other source.
    Master,
    /// Music discs aside, the game's music.
    Music,
    /// Jukeboxes and music discs.
    Records,
    /// Rain and thunder.
    Weather,
    /// Sounds blocks make.
    Blocks,
    /// Hostile creatures.
    Hostile,
    /// Friendly and neutral creatures.
    Neutral,
    /// Players.
    Players,
    /// Ambient and cave sounds.
    Ambient,
    /// Voice sounds.
    Voice,
    /// Interface sounds, such as a button click.
    Ui,
}

impl SoundSource {
    /// Its position in vanilla's `SoundSource` order, as the network sends it.
    pub fn index(self) -> usize {
        self as usize
    }
    /// Every source, in vanilla's order (`SoundSource.values()`).
    pub const ALL: [SoundSource; 11] = [
        Self::Master,
        Self::Music,
        Self::Records,
        Self::Weather,
        Self::Blocks,
        Self::Hostile,
        Self::Neutral,
        Self::Players,
        Self::Ambient,
        Self::Voice,
        Self::Ui,
    ];
}

/// How a sound fades with distance (`SoundInstance.Attenuation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SoundAttenuation {
    /// Heard at full volume everywhere.
    None,
    /// Fades linearly to silence at the sound's range.
    Linear,
}

/// A sound a client mod started with `play_local_sound`, to follow and control: `state`, `stop`
/// and `fade`. Each handle names one play and is never reused. Once the sound has ended, been
/// stopped or been cleared (leaving or changing levels stops every sound), the handle is stale: it
/// reads [`SoundState::Stopped`] and its writes do nothing. It stays valid across a change of
/// output device, which keeps the sounds playing.
///
/// Dropping or overwriting the handle doesn't stop the sound: keep a looping sound's handle while
/// it plays (stop it before starting another in its place), or nothing can stop it until the
/// player leaves the level.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its field is private, so mods cannot build or destructure it
pub struct SoundRef {
    pub(crate) id: u64,
}

/// Where a mod's sound is ([`SoundRef`]'s `state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum SoundState {
    /// Not started yet: queued for the next audio update, waiting out `play_local_sound`'s
    /// `after` ticks, or between a looping sound's repeats (`SoundPlay::looping`'s `delay`).
    Waiting,
    /// Playing (`SoundEngine.isActive`).
    Playing,
    /// Over: it ended, was stopped, faded to 0 or was cleared. It never plays again.
    Stopped,
}

/// A file-backed standalone model baked on every resource load.
// exhaustive: mods build every form with a struct literal and the game matches them without a wildcard
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum StandaloneModelForm {
    /// Bake one dependency with the blockstate baker's negative XYZ quarter-turns.
    Rotated {
        /// Namespaced identifier used to resolve the resulting `ModelRef`.
        id: String,
        /// Source model identifier, not the result identifier.
        model: String,
        /// Quarter-turn counts in X, Y, Z order, modulo four.
        turns: [u8; 3],
        /// Keep textures aligned to the resulting face's world basis.
        uvlock: bool,
    },
    /// Bake all dependencies unturned and concatenate their quads into one model.
    Combined {
        /// Namespaced identifier used to resolve the resulting `ModelRef`.
        id: String,
        /// Source model identifiers, in quad concatenation order.
        parts: Vec<String>,
    },
}

impl StandaloneModelForm {
    /// The resulting model's identifier.
    pub fn id(&self) -> &str {
        match self {
            Self::Rotated { id, .. } | Self::Combined { id, .. } => id,
        }
    }
}

// no wire: dispatch result retains a static owning-mod identity; not an owned transport record.
/// A replace hook's answer, or a collect hook's entry, with the mod that gave it: the dispatch
/// fills in `mod_id` (the answering mod's `[mod] id`), so no mod can answer for another.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Answered<T> {
    /// The replace hook's answer, or the collect hook's entry.
    pub answer: T,
    /// The `[mod] id` of the mod that answered.
    pub mod_id: &'static str,
}

/// A vanilla screen that a mod can open from `screen_opening`
/// ([`ScreenOpening::Vanilla`]).
/// Title targets select the named screen directly: `WorldSelect` shows even
/// an empty list, `WorldCreate` opens without the preparing screen, and
/// multiplayer targets skip the multiplayer warning. A replacement cannot
/// displace an active overlay or cover a server menu as a mod sub-screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ScreenTarget {
    /// The in-game pause menu (`paused`). World only.
    Pause,
    /// The options screen (`options`). World or title.
    Options,
    /// The player's inventory or creative inventory (`inventory` / `creative`). World only.
    Inventory,
    /// The advancements screen (`advancements`). World only. Returns to the
    /// pause menu when opened from there.
    Advancements,
    /// The statistics screen (`stats`). World only.
    Stats,
    /// The chat input screen (`chat`). World only.
    Chat,
    /// The main title screen (`title`). Title only.
    Title,
    /// The singleplayer world selection screen (`world_select`). Title only.
    WorldSelect,
    /// The Create New World screen (`world_create`). Title only.
    WorldCreate,
    /// The multiplayer server list (`multiplayer`). Title only.
    Multiplayer,
    /// The Add Server screen (`add_server`). Title only.
    AddServer,
    /// The Direct Connection screen (`direct_connect`). Title only.
    DirectConnect,
}

/// What a mod answers to `screen_opening` (`ScreenEvent.Opening`): the screen
/// that was about to open does not. The first mod to answer wins.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ScreenOpening {
    /// `Opening.setCanceled(true)`: the current screen stays open.
    Cancel,
    /// `Opening.setNewScreen(..)`: the answering mod's own screen
    /// (`Host::mod_screen_open`) opens instead, if it can open there (in a
    /// world or over the title screen, not over a book, a prompt or while a
    /// world loads; the screen that was about to open does then).
    ModScreen,
    /// `Opening.setNewScreen(..)`: another vanilla screen opens instead, if
    /// it can open in the current context; otherwise a warning naming the mod
    /// is logged and the screen that was about to open does.
    #[wire(since = 3)]
    Vanilla(ScreenTarget),
}

/// The stable identifier reported by screen hooks for an observed screen.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ScreenId {
    /// The same identifier as [`ScreenView::id`], such as `inventory` or `paused`.
    pub id: String,
}

/// The topmost screen's identity, without render or input state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ScreenIdentity {
    /// The same stable identifier as [`ScreenView::id`], such as `inventory` or `dialog`.
    pub id: String,
    /// The same menu type as [`ScreenView::menu`], if the screen has one.
    pub menu: Option<String>,
}

/// The sign the sign editor is on (`ScreensClientHost::sign_editor`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct SignEditView {
    /// The block position of the sign being edited.
    pub pos: BlockPos,
    /// Whether the side being edited is the sign's front (`true`) or back (`false`).
    pub front: bool,
}

/// A snapshot of the client-visible book or sign editor, from `ClientHost::editor_overlay`.
/// Changing the snapshot does not edit the book or sign.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EditorOverlayView {
    /// `book_view`, including a book on a lectern.
    BookView {
        /// Zero-based page index.
        page: usize,
        /// Displayed page count (at least one, even for an empty book).
        page_count: usize,
        /// The current page component, or none for an empty book.
        text: Option<Text>,
        /// The lectern, when reading from one.
        lectern: Option<BlockPos>,
        /// Whether the stock screen offers Take Book.
        can_take: bool,
    },
    /// `book_edit`, the page of a book and quill.
    BookEdit {
        /// Zero-based page index.
        page: usize,
        /// Displayed page count.
        page_count: usize,
        /// The current page text.
        text: String,
        /// The caret and selection anchor, in Unicode scalar characters.
        selection: [usize; 2],
    },
    /// `book_sign`, the title entry of a book and quill.
    BookSign {
        /// The proposed title, as shown in the title box.
        title: String,
        /// The author displayed under the title.
        author: String,
        /// The caret and selection anchor, in Unicode scalar characters.
        selection: [usize; 2],
    },
    /// `sign_edit` or `hanging_sign_edit`.
    Sign {
        /// The sign's block position.
        pos: BlockPos,
        /// True for the front side; false for the back side.
        front: bool,
        /// True for either mounting style of hanging sign.
        hanging: bool,
        /// The four lines displayed on the side being edited.
        lines: [String; 4],
        /// Zero-based index of the line that has the caret.
        line: usize,
        /// The active line's caret and selection anchor, in Unicode scalar characters.
        selection: [usize; 2],
    },
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// The open screen, for the screen hooks (`screen_render_post`, the
/// mouse ones `screen_mouse_button_pressed_pre`, `..._released_pre` and
/// `screen_mouse_scrolled_pre`, and the key ones
/// `screen_key_pressed_pre` and `screen_char_typed_pre`): what
/// it is, its menu and title, where its container panel is, how many slots its
/// menu has, and where the mouse and the frame's partial tick are.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ScreenView<'a> {
    /// One id per `Screen` (`Screen::id`): `inventory`, `creative`, `paused`,
    /// `stats`, `options`, `win`… Stable across releases, so a mod can match
    /// on it. Every container, station and mod window draws on the inventory
    /// screen and so reports `inventory`: tell them apart by `menu` and
    /// `title` (both None on a window the client opened itself) and by
    /// `slots`. The title's own screens report theirs: `title`,
    /// `world_select`, `world_create`, `world_create_flat`, `world_edit`,
    /// `multiplayer`, `add_server`, `direct_connect`…, with no menu, no title
    /// and no slots.
    /// Gameplay editor overlays report `book_view`, `book_edit`, `book_sign`,
    /// `sign_edit` or `hanging_sign_edit`, also with no menu, title or slots.
    /// Read their contents through `ClientHost::editor_overlay`.
    pub id: &'static str,
    /// The type id of the menu the server opened for this screen
    /// (`minecraft:generic_9x3`, `minecraft:furnace`, a mod's own id; a mount's
    /// inventory is `horizon:mount<n>`). None on a screen without one (the
    /// client's own inventory, creative, the pause menu, stats…) and for a
    /// menu type the client does not know.
    pub menu: Option<&'a str>,
    /// The title the server gave the open menu, if it has one: the component
    /// itself, borrowed as an owned API component tree.
    /// None when the server gave none, on a screen the client opened, and
    /// while playing.
    pub title: Option<&'a Text>,
    /// The screen's container panel in GUI pixels, `[x, y, width, height]`;
    /// the whole window for a screen with none. The panel is where the game
    /// draws the window: 176 wide for most, wider for the merchant and the
    /// beacon, a mod screen's own size for a mod's. For an editor
    /// overlay, this is the stock editor frame, excluding its full-window shade.
    pub rect: [f32; 4],
    /// The slots the open menu has, as `Game::slots` counts them: the player
    /// inventory's 36, then the container's, the station's, the mod screen's
    /// or the crafting grid's (a screen with no menu of its own still counts
    /// the inventory menu's). Counted, not listed.
    pub slots: usize,
    /// The pointer in GUI pixels (`Screen.mouseX`, `mouseY`, from the
    /// window's top left), as `cursor` gives it: for hover highlights.
    pub mouse: [f32; 2],
    /// This frame's partial tick (`getGameTimeDeltaPartialTick(false)`, 0 to
    /// 1): what the screen draws animation against.
    pub partial_tick: f32,
}

/// A built-in control on a screen reported to [`Hooks::screen_init_post_v2`].
///
/// Listeners receive the screen's built controls in registration order and may
/// remove entries from `event.children` so the screen neither draws nor clicks
/// them until it initializes again (mode change, screen reopen, or resize).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct ScreenChild {
    /// Stable identifier of the control on this screen (for example
    /// `"singleplayer"`, `"options"`, `"quit-game"`,
    /// `"not-affiliated-with-mojang-or-microsoft"` on the title screen, or
    /// `"back-to-game"`, `"options"`, `"save-and-quit-to-title"` on the pause
    /// screen).
    pub id: String,
    /// Translation key labelling the control (for example `"menu.singleplayer"`,
    /// `"menu.options"`, `"horizon.title.not_affiliated"`), or its plain label
    /// when it has no single translation key.
    pub label: String,
    /// The control's bounding box in GUI pixels: `[x, y, width, height]`.
    pub bounds: [f32; 4],
    /// Whether the control is currently active (clickable).
    pub active: bool,
}

impl ScreenChild {
    /// Constructs a screen child entry.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        bounds: [f32; 4],
        active: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            bounds,
            active,
        }
    }
}

/// A button a mod adds to an open vanilla or title screen through [`Hooks::screen_widgets`].
///
/// The game draws it with its own button art on top of the screen and routes a left click on
/// it to the owning mod's [`Hooks::screen_widget_click`]. A mod supplies the same id on every
/// frame the button is shown so its callback can tell its buttons apart.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct ScreenWidget {
    /// The mod's own identifier for this widget, passed back to [`Hooks::screen_widget_click`].
    pub id: String,
    /// Its label, drawn centred with the game's font.
    pub label: Text,
    /// `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
    /// An inactive button is greyed out and takes no click.
    pub active: bool,
}

impl ScreenWidget {
    /// An active button labelled `label` at `rect` (`[x, y, width, height]` in GUI pixels).
    pub fn button(id: impl Into<String>, label: Text, rect: [f32; 4]) -> Self {
        Self {
            id: id.into(),
            label,
            rect,
            active: true,
        }
    }
}

/// Mouse input about to be handled by a container screen.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub enum ContainerMouseInput {
    /// A press or release. Buttons use GLFW indices: 0 left, 1 right, 2 middle.
    Button {
        /// The GLFW button index.
        button: i32,
        /// `true` for a press, `false` for a release.
        pressed: bool,
    },
    /// Scrolling in x and y, with the same scaling as `screen_mouse_scrolled_pre`.
    Scroll([f64; 2]),
    /// A pointer movement with a held button.
    Drag {
        /// The GLFW button index.
        button: i32,
        /// The pointer movement in GUI pixels.
        delta: [f32; 2],
    },
}

/// A camera-local visual light, with no gameplay light or shadow writes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ColoredLight {
    /// The light's position in blocks.
    pub at: [f64; 3],
    /// The colour as `0xRRGGBB`.
    pub rgb: u32,
    /// How far it reaches, in blocks.
    pub radius: f32,
    /// The light's strength.
    pub intensity: f32,
}

impl ColoredLight {
    /// A light at `at` in `rgb`, reaching `radius` blocks at strength `intensity`.
    pub const fn new(at: [f64; 3], rgb: u32, radius: f32, intensity: f32) -> Self {
        Self {
            at,
            rgb,
            radius,
            intensity,
        }
    }
}

/// The minimap a native mod shows (`minimap`), drawn by Horizon's
/// minimap: its corner, its side in GUI pixels, blocks per map pixel,
/// turning with the player or north up, round or square.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct Minimap {
    /// The screen corner the map sits in.
    pub corner: Corner,
    /// The map's side length in GUI pixels.
    pub size: f32,
    /// How many blocks one pixel covers; larger zooms out.
    pub blocks_per_pixel: f32,
    /// Turn the map with the player's facing instead of keeping north up.
    pub rotate: bool,
    /// Draw the map as a circle instead of a square.
    pub round: bool,
}

/// A marker a mod puts on the minimap (`minimap_markers`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct MinimapMarker {
    /// World position `[x, z]` in blocks; y is not projected.
    pub at: [f64; 2],
    /// Dimension id (`minecraft:overworld`); `None` is the player's. Others hide.
    pub dimension: Option<String>,
    /// Atlas sprite, as `MapDecoration::sprite`; unknown left out, `None` a dot.
    pub sprite: Option<String>,
    /// Tint or dot colour as `0xRRGGBB`.
    pub rgb: u32,
    /// Short label beside the icon; empty draws none.
    pub label: String,
    /// Clamp to the rim when off the map, instead of hiding.
    pub clamp_to_edge: bool,
}

impl MinimapMarker {
    /// A marker at world `[x, z]`, shown in every dimension as a white dot.
    pub fn new(at: [f64; 2]) -> Self {
        Self {
            at,
            dimension: None,
            sprite: None,
            rgb: 0xFF_FFFF,
            label: String::new(),
            clamp_to_edge: false,
        }
    }
}

/// Keep the payload sent to the next listener bounded, including across
/// the Wasm boundary. A collector can only append to earlier contributions.
pub(crate) fn limit_minimap_markers(
    _: &str,
    previous: &[MinimapMarker],
    markers: &mut Vec<MinimapMarker>,
) {
    let mut kept: Vec<_> = previous.iter().take(256).cloned().collect();
    for mut marker in markers.drain(..).take(1024).skip(previous.len()) {
        if kept.len() == 256 {
            break;
        }
        if !marker.at.iter().all(|v| v.is_finite())
            || marker.dimension.as_ref().is_some_and(|id| id.len() > 256)
            || marker.sprite.as_ref().is_some_and(|id| id.len() > 256)
        {
            continue;
        }
        marker.label = marker.label.chars().take(24).collect();
        kept.push(marker);
    }
    *markers = kept;
}

/// An item the panel shows (`panel_items`): its id
/// (`minecraft:diamond`), a count (1 draws none) and its components beyond
/// the item's own, in vanilla's item syntax, or "".
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct Stack {
    /// The item identity, resolved once at load.
    pub item: ItemKey,
    /// How many are in the stack.
    pub count: u32,
    /// The stack's data components, as the game's JSON form.
    pub components: String,
}

/// How a mod's item panel (`panel_items`) looks (`panel_style`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PanelStyle {
    /// The recipe book's page arrows and a plain search box (the default).
    #[default]
    RecipeBook,
    /// A recipe viewer's: square page buttons on a bar over the items and
    /// the viewer's search box, as Horizon's Recipes panel draws them.
    Viewer,
    /// JEI's look on Minecraft 1.12: the items flush with the screen's right
    /// edge under a row of square page buttons that always shows (they wrap
    /// around), the viewer's search box at the foot of the screen with a
    /// settings button beside it that opens the mod's page in Options > Mods,
    /// and a whole slot lit under the pointer.
    Classic {
        /// The search box under the window when there is room below it (JEI's
        /// "center search bar"), else under the items.
        centred_search: bool,
        /// Lay the panel out beside a window at least this wide, centred on
        /// the screen (a recipe screen the mod draws over the container);
        /// 0 for the container's own.
        window_width: u16,
    },
}

/// What the player did on a native mod's panel (`panel_event`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
#[wire(before = 3, previous = crate::published_events::PanelEvent)]
pub enum PanelEvent {
    /// A click on an item of the panel, by its index in
    /// `panel_items`' list.
    Clicked {
        /// The item's index in the panel's list.
        index: u32,
        /// Whether it was a right click.
        right: bool,
    },
    /// The search box's text, each time the player changes it.
    Search(String),
    /// A physical key (`key.keyboard.r`) went down
    /// while the pointer was on an item: a slot of the screen's, or the
    /// panel's.
    Key {
        /// The key's name, such as `key.keyboard.r`.
        key: String,
        /// The item the pointer was on.
        stack: Stack,
    },
    /// A click on a slot, extra well, or fluid well of a recipe the panel
    /// shows: the recipe's index in `panel_recipes`' list, the slot's index
    /// in it (kept `slots`, then kept `results`, then kept `extra_inputs`,
    /// then kept `extra_outputs`, then kept `fluid_inputs`, then kept
    /// `fluid_outputs`), and the stack it showed then (`Some` for item
    /// slots, results, and resolved `WellIcon::Item` extra wells; `None`
    /// for non-item extra wells and fluid wells).
    SlotClicked {
        /// The recipe's index in the panel's list.
        recipe: u32,
        /// The slot's index in the recipe; kept `slots`, then kept `results`,
        /// then kept `extra_inputs`, then kept `extra_outputs`, then kept
        /// `fluid_inputs`, then kept `fluid_outputs`.
        slot: u32,
        /// The stack the slot showed then, or `None` for non-item extra wells
        /// and fluid wells.
        stack: Option<Stack>,
        /// Whether it was a right click.
        right: bool,
    },
    /// The action button of the recipe at this index.
    Action(u32),
    /// The player turned the recipes' page: the index of the first recipe
    /// now shown.
    Page(u32),
    /// The recipe page's back button.
    Back,
    /// The player picked the tab at this index.
    Tab(u32),
    /// A physical key (`key.keyboard.r`) went down
    /// while the pointer was on a fluid well of a recipe the panel shows:
    /// a plain fluid input or output, or an extra well with `WellIcon::Fluid`.
    #[wire(since = 6)]
    KeyOverFluid {
        /// The key's name, such as `key.keyboard.r`.
        key: String,
        /// The recipe's index in the panel's list.
        recipe: u32,
        /// The slot's index in the recipe; kept `slots`, then kept `results`,
        /// then kept `extra_inputs`, then kept `extra_outputs`, then kept
        /// `fluid_inputs`, then kept `fluid_outputs`. Extra wells keep their
        /// existing indices.
        slot: u32,
        /// The fluid the well showed then.
        fluid: FluidStack,
    },
}

pub use super::recipe_view::{RecipeLayout, RecipeResult, RecipeView, RecipeWell, WellIcon};

/// A native mod's `controller_move` answer for one local player tick.
// no wire: native-only controller input hook.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ControllerMoveOverride {
    /// `[left, forward]`, in gameplay coordinates. Non-finite answers are discarded; the
    /// game limits the vector to unit length. Zero suppresses only this stick, not the keys.
    pub direction: [f32; 2],
    /// Keep the analog angle and magnitude instead of applying `LocalPlayer`'s square
    /// movement transform. The normal 0.98, item-use and crouch multipliers still apply.
    /// This has no effect on external servers, digital input or vehicle physics.
    pub bypass_square_movement: bool,
}

impl ControllerMoveOverride {
    /// Answer `controller_move` with a direction and whether to skip square movement.
    pub fn new(direction: [f32; 2], bypass_square_movement: bool) -> Self {
        Self {
            direction,
            bypass_square_movement,
        }
    }
}

/// Right-stick axes and game options before the native `controller_look` hook.
// no wire: native-only controller input hook.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ControllerLookInput {
    /// `[right, up]` in `[-1, 1]`, before the dead zone or inversion.
    pub axes: [f32; 2],
    /// Configured controller look dead zone.
    pub deadzone: f32,
    /// Applied controller look sensitivity on a 0–1 scale (0.5 is the default).
    pub sensitivity: f32,
    /// Whether the applied settings invert the horizontal axis.
    pub invert_x: bool,
    /// Whether the applied settings invert the vertical axis.
    pub invert_y: bool,
    /// Elapsed seconds for this frame, capped at 0.1 as in stock stick look.
    pub frame_seconds: f32,
    /// A spyglass in use in first person, the condition for stock scope slowdown.
    pub first_person_scoping: bool,
    /// Whether the player is connected to an external multiplayer server.
    pub external_server: bool,
}

impl ControllerLookInput {
    /// The game's sample passed to `controller_look`.
    // hidden: the game constructs the call's read-only sample.
    #[doc(hidden)]
    pub fn from_game(
        axes: [f32; 2],
        deadzone: f32,
        sensitivity: f32,
        inverted: [bool; 2],
        frame_seconds: f32,
        first_person_scoping: bool,
        external_server: bool,
    ) -> Self {
        let [invert_x, invert_y] = inverted;
        Self {
            axes,
            deadzone,
            sensitivity,
            invert_x,
            invert_y,
            frame_seconds,
            first_person_scoping,
            external_server,
        }
    }
}

/// The zoom a native mod asks for (`zoom`): the factor (1 is none), eased through the
/// field of view like the spyglass when `smooth`, and the scale of mouse turning.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct Zoom {
    /// The zoom as a multiple of the normal view; 1 is no zoom.
    pub factor: f32,
    /// Whether the camera eases into the zoom.
    pub smooth: bool,
    /// Scale applied to mouse turning while zoomed.
    pub turn: f32,
}

/// `ParticleStatus`: how many particles a client shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ParticleStatus {
    /// All particles.
    All,
    /// Fewer particles.
    Decreased,
    /// Only the essential particles.
    Minimal,
}

/// The client's ordinary crosshair hit (`Minecraft.hitResult`), within the
/// current interaction ranges. Entity handles belong to the current client
/// level's epoch, including dragon parts; a replacement level invalidates them.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CrosshairTarget {
    /// The crosshair is on a block.
    Block {
        /// The block's position.
        pos: BlockPos,
        /// The block's state.
        state: BlockState,
        /// Where on the block the ray hit.
        hit: BlockHit,
    },
    /// The crosshair is on an entity.
    Entity {
        /// The entity under the crosshair.
        entity: EntityRef,
        /// The hit point in blocks.
        point: [f64; 3],
    },
}

/// A read-only snapshot of a living entity as this client holds it, from
/// `ClientHost::client_living_snapshot`: the local player, or an entity the
/// server tracks to this window. It is a plain value taken at call time, with
/// no write methods and no conversion into a `LivingRef`, so holding one can
/// never change the entity; it goes stale harmlessly as the entity changes.
///
/// Every field but `entity` is its own `Option`, filled only from state the
/// client already holds for rendering. `None` means unknown here: the server
/// never sent it, or the question does not apply to this kind. It never means
/// zero, empty or false, so a tooltip hides the line instead of printing a
/// wrong one. A synced zero, an empty equipment slot inside `Some`, and a
/// synced adult `baby: Some(false)` stay distinct from unknown.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientLivingSnapshot {
    /// The entity this snapshot was taken of, as passed to the read.
    pub entity: EntityRef,
    /// The entity's type (`Entity.getType`), when the client can name it.
    pub kind: Option<EntityTypeKey>,
    /// Current health (`LivingEntity.getHealth`) as synced to this client.
    /// The server leaves out a health of 1, so an entity whose other data
    /// arrived without one has 1.
    pub health: Option<f32>,
    /// Maximum health (`LivingEntity.getMaxHealth`) as this client holds it.
    /// The server leaves out one it never touched, so once the entity's data
    /// or attributes have arrived an unsent maximum is its type's default.
    pub max_health: Option<f32>,
    /// Absorption (`LivingEntity.getAbsorptionAmount`) as synced to this client,
    /// which happens for the local player alone.
    pub absorption: Option<f32>,
    /// Whether the entity is alive (`LivingEntity.isAlive`): a dying entity
    /// mid death animation is not, and still answers while tracked.
    pub alive: Option<bool>,
    /// Whether the entity is a baby (`LivingEntity.isBaby`). `None` for a
    /// kind that cannot be a baby and for armor stands and the dragon.
    pub baby: Option<bool>,
    /// Whether a tamable kind is tamed (`TamableAnimal.isTame`,
    /// `AbstractHorse.isTamed`). `None` for a kind that cannot be tamed, so a
    /// tooltip never prints wild for a wolf whose state was not synced. The
    /// owner is never part of the snapshot.
    pub tamed: Option<bool>,
    /// Whether a tamable animal is in its sitting pose
    /// (`TamableAnimal.isInSittingPose`). `None` for horses, camels and every
    /// kind that is not a tamable animal.
    pub sitting: Option<bool>,
    /// The eight equipment slots in `EquipmentSlot` order
    /// (`LivingEntity.getItemBySlot` for each), when the client holds
    /// equipment state for the entity. A slot inside `Some` is `None` when
    /// known empty or unsupported for the kind; the whole field is `None`
    /// when the client holds no equipment state, as for the dragon.
    pub equipment: Option<[Option<ItemStack>; 8]>,
    /// The active effects (`LivingEntity.getActiveEffects`) the client holds,
    /// in their stored order. `Some` with an empty list only when the client
    /// knows the entity has none, as for the local player. For a tracked
    /// entity the server sends effects only in some cases (to its riders), so
    /// an empty held list reads `None`, unknown, never known-none. Armor
    /// stands and the dragon keep no effects and read `None`.
    pub effects: Option<Vec<ActiveEffect>>,
}

impl ClientLivingSnapshot {
    /// A snapshot of `entity` of type `kind` with every field unknown; the
    /// game fills in what this client holds before handing it to a mod.
    pub fn new(entity: EntityRef, kind: Option<EntityTypeKey>) -> Self {
        Self {
            entity,
            kind,
            health: None,
            max_health: None,
            absorption: None,
            alive: None,
            baby: None,
            tamed: None,
            sitting: None,
            equipment: None,
            effects: None,
        }
    }
}

/// A custom boss bar (vanilla's `CustomBossEvent`, the `/bossbar` ones) of an
/// open server world. It holds the world's epoch and the bar's UUID, so a bar
/// that was removed (even if its id was added again) or a handle from an
/// earlier open reads as `None` and changes nothing. Mob and raid bars are not
/// custom boss events and have no handle.
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct BossBarRef {
    pub(crate) epoch: WorldEpoch,
    pub(crate) uuid: u128,
}

/// `BossEvent.BossBarColor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BossBarColor {
    /// A pink bar.
    Pink,
    /// A blue bar.
    Blue,
    /// A red bar.
    Red,
    /// A green bar.
    Green,
    /// A yellow bar.
    Yellow,
    /// A purple bar.
    Purple,
    /// A white bar.
    White,
}

impl BossBarColor {
    /// Every color, in ordinal order.
    pub const ALL: [Self; 7] = [
        Self::Pink,
        Self::Blue,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Purple,
        Self::White,
    ];
    /// `BossBarColor.getName`: `pink`, `blue`, `red`, `green`, `yellow`,
    /// `purple` or `white`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pink => "pink",
            Self::Blue => "blue",
            Self::Red => "red",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Purple => "purple",
            Self::White => "white",
        }
    }
    /// The color with that name, or None for one vanilla doesn't have.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|color| color.name() == name)
    }
}

/// `BossEvent.BossBarOverlay`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BossBarOverlay {
    /// Progress.
    Progress,
    /// Notched6.
    Notched6,
    /// Notched10.
    Notched10,
    /// Notched12.
    Notched12,
    /// Notched20.
    Notched20,
}

impl BossBarOverlay {
    /// Every overlay, in ordinal order.
    pub const ALL: [Self; 5] = [
        Self::Progress,
        Self::Notched6,
        Self::Notched10,
        Self::Notched12,
        Self::Notched20,
    ];
    /// `BossBarOverlay.getName`: `progress`, `notched_6`, `notched_10`,
    /// `notched_12` or `notched_20`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Progress => "progress",
            Self::Notched6 => "notched_6",
            Self::Notched10 => "notched_10",
            Self::Notched12 => "notched_12",
            Self::Notched20 => "notched_20",
        }
    }
    /// The overlay with that name, or None for one vanilla doesn't have.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|overlay| overlay.name() == name)
    }
}

/// One boss bar the client shows (vanilla's `LerpingBossEvent`), as
/// `customize_boss_event_progress` reads it. Any bar the server sends: mob,
/// raid and `/bossbar` ones alike.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientBossBar {
    /// The bar's UUID, as the server's boss event packets name it.
    pub uuid: u128,
    /// The title drawn above the bar.
    pub name: Text,
    /// The fill drawn this frame, 0 to 1 (`getProgress`, eased toward the
    /// server's value).
    pub progress: f32,
    /// The bar's color.
    pub color: BossBarColor,
    /// The notches drawn over it.
    pub overlay: BossBarOverlay,
    /// Whether it darkens the sky (`shouldDarkenScreen`).
    pub darken_screen: bool,
    /// Whether it plays the boss music (`shouldPlayBossMusic`).
    pub play_boss_music: bool,
    /// Whether it thickens the fog (`shouldCreateWorldFog`).
    pub create_world_fog: bool,
}

/// One player's open menu, invalidated on close, replacement or reconnect.
/// Client menu handles are also invalidated on respawn.
///
/// Clicks require a mutable client host, not a server or a read-only hook:
/// ```compile_fail
/// use mod_api::{MenuRef, ServerHost};
/// fn wrong(menu: MenuRef, host: &mut dyn ServerHost) {
///     menu.click(host, &[]);
/// }
/// ```
/// ```compile_fail
/// use mod_api::{MenuRef, ClientHost};
/// fn wrong(menu: MenuRef, host: &dyn ClientHost) {
///     menu.click(host, &[]);
/// }
/// ```
#[derive(horizon_mod_api_macros::Wire)]
#[wire(internal_field_layouts)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct MenuRef {
    pub(crate) player: PlayerRef,
    pub(crate) window: i32,
    pub(crate) generation: u64,
}

/// Per-window targeting controls. Defaults preserve vanilla picking. Reach remains backed
/// by `minecraft:block_interaction_range` and `minecraft:entity_interaction_range`; a server
/// mod changes those through the player's living attribute handle, not these client controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ClientTargeting {
    /// Include source and flowing fluid shapes in the ordinary outline pick.
    pub pick_liquids: bool,
    /// Let entity picks and mod-selected attacks pass block outlines on this client.
    pub hit_through_walls: bool,
    /// Prefer this client-level entity for the crosshair and attacks; None restores the ray.
    /// Stale, self, unsupported, out-of-reach or occluded targets cannot be attacked.
    pub entity: Option<EntityRef>,
}

/// The synced entity flags of an entity this client is shown, from
/// `ClientHost::client_entity_flags`: only what the server has sent this client
/// (`Entity.DATA_SHARED_FLAGS_ID`), so an invisibility effect the server did not
/// sync reads as visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientEntityFlags {
    /// The synced `FLAG_INVISIBLE` bit of `Entity.DATA_SHARED_FLAGS_ID`, and only that: it says
    /// nothing of how the client draws the entity (an invisible teammate still renders
    /// translucent) and nothing of an invisibility effect the server did not sync.
    pub invisible: bool,
    /// The synced `FLAG_GLOWING` bit of `Entity.DATA_SHARED_FLAGS_ID`, and only that: a
    /// spectator's glowing highlight of players does not set it, and the outline's colour and
    /// whether it is drawn are the client's.
    pub glowing: bool,
}

impl ClientEntityFlags {
    /// The flags from their two values.
    pub fn new(invisible: bool, glowing: bool) -> Self {
        Self { invisible, glowing }
    }
}

#[cfg(test)]
mod panel_event_wire_tests {
    use super::PanelEvent;
    use crate::wire::revision_tests::{bytes, read};
    use crate::wire::{REVISION, WireError};
    use crate::{FluidKey, FluidStack};

    fn sample_fluid() -> FluidStack {
        let _ = crate::__private::resolve_fluids(&["minecraft:water"], &["minecraft:water"]);
        FluidStack::new(FluidKey::from_slot(0).expect("fluid slot 0"), 250)
    }

    #[test]
    fn key_over_fluid_round_trips_at_revision_6_and_is_refused_earlier() {
        let event = PanelEvent::KeyOverFluid {
            key: "key.keyboard.r".into(),
            recipe: 2,
            slot: 7,
            fluid: sample_fluid(),
        };
        let now = bytes(&event, 6).expect("revision 6 writes KeyOverFluid");
        assert_eq!(read::<PanelEvent>(&now, 6).unwrap(), event);
        assert_eq!(read::<PanelEvent>(&now, REVISION).unwrap(), event);

        assert_eq!(
            bytes(&event, 5),
            Err(WireError::Newer("PanelEvent::KeyOverFluid"))
        );
        // Tag 8 is the ninth case: at revision 5 the enum had eight cases, so
        // the new tag is refused rather than read as another event.
        assert_eq!(&now[..4], &8u32.to_le_bytes());
        assert!(
            matches!(read::<PanelEvent>(&now, 5), Err(WireError::Tag(_))),
            "older readers must not misread KeyOverFluid"
        );
    }
}
