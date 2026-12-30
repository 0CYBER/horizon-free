//! Native hook implementations, split by catalog area.
//!
//! Hook documentation and contract versions live in the catalog, not a shared changelog.
//!
//! Native mods are built against an exact game revision, rather than a hook API revision.
//! Bodies have no `cfg` and no macros: horizon-mixins refuses a target with
//! either (`tests::hook_points_stay_hookable`).

/// Generated dispatch entry points, not hand-written hook implementations.
mod fire;
pub(in crate::game) use fire::{
    BlockDropsCall, BlockScreenEffectDrawCall, CanBeReplacedCall, ConnectsToCall,
    EntityChangeBlockPreCall, ItemAfterVerticalCollisionCall, OnPlaceCall, UpdateShapeCall,
};
use mod_api::{
    BlockEntityDataSource, BlockEntityRef, BlockSoundCause, BlockSoundType, ClockAdjustment,
    WebSocketEvent, WebSocketTicket,
};

use super::native_data_maps::DataMapType;
use super::{
    Game, GameLevel, LevelDimension, ReplacedScreen, Screen,
    execution_role::{self, ExecutionRole},
    mod_api_host::{self, LevelView},
    native_block_entity_draw::BlockEntityDraw,
    native_configs::ConfigFile,
    native_mob_draw::{MobRender, PlayerRender},
    native_panel_recipes::RecipePage,
};
use horizon_client::block_contact::Pending;
#[cfg(test)]
use horizon_client::mobs::Damage;
use horizon_client::{
    atlas_sources::qualified,
    biome::{BiomeColors, SpawnEntry},
    block_entities::Pos,
    chat::ChatSource,
    containers::{
        BlockEntity, MOD_MENUS, ModBlockEntityFields, ModContainer, ModEnergyBuffer, ModFluidTanks,
    },
    crafting::{Ingredient, recipe_result},
    extras::Corner,
    extras_hud::Corners,
    fast_hash::FxHashMap,
    first_person::Hand,
    health::{
        Attack, DamageContainer, DamageHooks, DamageLevel, HurtSource, Hurting, Knock, ShieldBlock,
        Victim,
    },
    hud::{HudBatch, rgba},
    hud_layout::GuiDraw,
    items::ItemStack,
    keybinds,
    lan::menu::Slots,
    merchant::MerchantOffer,
    mobs::Who,
    mod_list::{
        self, Installed, KeyMapping, NativePage, NativeSetting, NativeSettingValue,
        NativeSettingVisibility,
    },
    music::{Music, MusicLayer},
    particles::{ParticleOptions, ParticleType},
    text::Text,
};
use horizon_client_core::gamerules::Value as GameRuleValue;
use horizon_client_core::suggestion::Suggestion;
use horizon_core::{
    connection_kind::ConnectionKind,
    geometry::Direction,
    position::BlockPos,
    random::LegacyRandom,
    ticks::{ScheduleResult, TickPriority},
};
use horizon_world::level::{BonemealCheck, PlaceContext};
use mod_api::CommandSource;
use mod_api::CreativeTabEdit;
use mod_api::ExportState;
use mod_api::GameMode;
use mod_api::GameTests;
use mod_api::SweptEntity;
pub use mod_api::game::{PhantomSpawnResult, Shake, SleepProblem};
use mod_api::{
    self, Answered, BlockPlacement, BlockTintSources, CameraDrawContext, CauldronFluidContents,
    CauldronInteractions, ClientAudioOptions, ClientChatOptions, ClientGraphicsOptions,
    ClientGuiOptions, ClientInputOptions, ClientItemExtensionsRegistrar, ClientMiningPrediction,
    ClientModifiers, ClientOption, ClientOptionError, ClientOptionValue, ClientReloadListeners,
    ColorResolvers, CommandInvocation, EnchantmentDamageEffects, EnchantmentInfo, EntityLayers,
    EntityRef, EntityRenderStateModifiers, EntityRenderers, GameRuleActor, HandRender,
    InsideEffects, InteractionAttempt, InteractionKey, ItemEntityRef, JsonAnimationType,
    LayerDefinition, LifecycleContext, LivingRef, LoadConditions, NoteBlockChange,
    ParticleProviders, PathComputationType, Placement, PlayerRef, PoiTypeExtensions,
    RecipeBookCategory, ResourcePackInfo, ScreenId, ScreenOpening, ScreenshotImage,
    ServerReloadListeners, ServerTickPhase, SpecialModelRenderers, TicketController, ToolUse,
    VillagerProfessions, VillagerTypes, WorldPhase,
};
use mod_api::{
    ActiveEffect, AttachmentStore, BlockClick, BlockUpdateFlags, BonemealSource, ChunkRef,
    FluidStack, ItemClick, ItemDrop, LevelRef, LogicalSide, NeighbourUpdate, TooltipElement,
    TriState, UsePhase,
};
use mod_api::{
    BlockKey, DebugEntry, DebugRenderer, EffectKey, GuiLayer, HiddenParts, HttpOutcome, HttpTicket,
    MapDecorationType, ParticleGroup, PlayerBodyPose, PosedParts, RuntimeSprite,
    SessionJoinOutcome, SessionJoinTicket, SkullModel, TaskId, TextureAtlasRegistration,
};
pub(crate) use mod_api::{
    BlockRim, ClientPacket, ClientPayload, ColoredLight, ContainerLootFilled, ExplosionStart,
    ItemFished, LootDrops, PanelEvent, PortalShape, ScreenChild, ScreenView, ScreenWidget,
};
use mod_api::{
    CameraType, Despawn, Identifier, MobRef, PermissionLevel, RailShape, SoundPlay, SoundRef,
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub(in crate::game) fn draw_gui_sprite(
    atlas: &horizon_client::hud::HudAtlas,
    batch: &mut HudBatch,
    name: &str,
    src: [f32; 4],
    dst: [f32; 4],
    tint: Option<u32>,
) -> bool {
    let Some(mut r) = atlas.gui_lookup(name) else {
        return false;
    };
    let (du, dv) = ((r.u1 - r.u0) / r.w as f32, (r.v1 - r.v0) / r.h as f32);
    r.u0 += src[0] * du;
    r.v0 += src[1] * dv;
    r.u1 = r.u0 + src[2] * du;
    r.v1 = r.v0 + src[3] * dv;
    let [a, red, green, blue] = tint.unwrap_or(u32::MAX).to_be_bytes();
    batch.rect_uv(dst[0], dst[1], dst[2], dst[3], r, rgba(red, green, blue, a));
    true
}

/// [`DrawContext::sprite_quad`](mod_api::DrawContext::sprite_quad): corners in GUI pixels moved
/// by `translation`, each with a UV corner in sprite units. A live dynamic texture binds its
/// standalone texture and samples UVs with its own sampler; a GUI sprite maps UVs in its
/// `0..=1` bounds into its atlas rect. False, with nothing drawn, for an unknown sprite, a UV
/// outside `0..=1` on a GUI sprite, or a non-finite corner, UV or translation.
pub(in crate::game) fn draw_sprite_quad(
    atlas: &horizon_client::hud::HudAtlas,
    dynamic_textures: &horizon_client::hud::dynamic_textures::DynamicTextures,
    batch: &mut HudBatch,
    name: &str,
    corners: [[f32; 2]; 4],
    uv: [[f32; 2]; 4],
    tint: Option<u32>,
    [dx, dy]: [f32; 2],
) -> bool {
    let finite = dx.is_finite()
        && dy.is_finite()
        && corners.iter().all(|&[x, y]| {
            x.is_finite() && y.is_finite() && (x + dx).is_finite() && (y + dy).is_finite()
        })
        && uv.iter().all(|&[u, v]| u.is_finite() && v.is_finite());
    if !finite {
        return false;
    }
    let corners = corners.map(|[x, y]| [x + dx, y + dy]);
    let [a, red, green, blue] = tint.unwrap_or(u32::MAX).to_be_bytes();
    let color = rgba(red, green, blue, a);
    if let Some((handle, _)) = dynamic_textures.lookup(name) {
        let start = batch.vertices.len();
        batch.quad(corners, uv, color);
        batch.blend_since(start, horizon_client::hud::Blend::DynamicTexture(handle));
        return true;
    }
    let Some(r) = atlas.gui_lookup(name) else {
        return false;
    };
    if uv
        .iter()
        .any(|&[u, v]| !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v))
    {
        return false;
    }
    let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
    batch.quad(
        corners,
        uv.map(|[u, v]| [r.u0 + u * du, r.v0 + v * dv]),
        color,
    );
    true
}
use winit::{event::MouseButton, keyboard::KeyCode};
use {
    horizon_core::{
        nbt::{Compound, Tag},
        use_animation::UseAnimation,
    },
    horizon_world::{
        fluid::FluidKind,
        level::{LevelAccess, PlacementContext, Ticks},
        registry::{BlockRegistry, BlockStateId},
    },
};

include!(concat!(env!("OUT_DIR"), "/native_hook_modules.rs"));
pub(in crate::game) use add_attribute_tooltips::HookedAttributeTooltips;
#[cfg(test)]
pub(in crate::game) use base::parse_recipe_fluid_ingredient;
pub(in crate::game) use bounce_restitution::install_block_contact_hooks;
pub(in crate::game) use client_gui_state::ToastHolds;
#[cfg(test)]
pub(in crate::game) use client_sign_submit::tests::with_listener as with_sign_submit_listener;
pub(in crate::game) use client_toasts::ModToasts;
pub(in crate::game) use living_change_target::NativeHookHost;
pub(in crate::game) use living_death::death_listened;
pub(in crate::game) use resolve_player_skin::ActiveLocalPlayerSkin;
pub(in crate::game) use screen_controls::Presentations;
pub(in crate::game) use screen_transparent_background::BlurRegions;
pub(in crate::game) use sound_type::SoundView;
include!("shared.rs");

use mod_api::ModBlockEntity;
