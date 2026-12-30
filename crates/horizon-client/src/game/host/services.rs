//! The game's side of the `services` area (`horizon-mod-api/src/host/services.rs`).
use crate::game::{Game, api_values::TryIntoEngine};
use mod_api::{prelude::*, *};

impl ClientSession for Game<'_> {
    fn client_server(&self) -> Option<ClientServer> {
        mod_api::__private::check_access(
            "client_server",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_server()
    }
    fn client_level(&self) -> Option<LevelRef> {
        mod_api::__private::check_access("client_level", mod_api::__private::LoadAccess::WorldOnly);
        self.native_client_level()
    }
    fn client_command_invocation(&self, line: &str) -> Option<CommandInvocation> {
        mod_api::__private::check_access(
            "client_command_invocation",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_client_command_invocation(line)
    }
    fn client_language(&self) -> Option<String> {
        mod_api::__private::check_access(
            "client_language",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_language()
    }
    fn client_latency(&self) -> Option<u32> {
        mod_api::__private::check_access(
            "client_latency",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_latency()
    }
    fn client_server_brand(&self) -> Option<String> {
        mod_api::__private::check_access(
            "client_server_brand",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_server_brand()
    }
    fn should_hide_messages_from(&self, sender: u128) -> Option<bool> {
        mod_api::__private::check_access(
            "should_hide_messages_from",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_should_hide_messages_from(sender)
    }
    fn client_tab_list(&self) -> Option<ClientTabList> {
        mod_api::__private::check_access(
            "client_tab_list",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_tab_list()
    }
    fn client_sidebar(&self) -> Option<ClientSidebar> {
        mod_api::__private::check_access(
            "client_sidebar",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_sidebar()
    }
    fn client_waypoints(&self) -> Option<ClientWaypoints> {
        mod_api::__private::check_access(
            "client_waypoints",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_waypoints()
    }
    fn client_titles(&self) -> Option<ClientTitles> {
        mod_api::__private::check_access(
            "client_titles",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_titles()
    }
    fn client_boss_bars(&self) -> Option<Vec<ClientBossBarEntry>> {
        mod_api::__private::check_access(
            "client_boss_bars",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_boss_bars()
    }
    fn client_fishing_hook(&self) -> Option<ClientFishingHook> {
        mod_api::__private::check_access(
            "client_fishing_hook",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_fishing_hook()
    }
    fn client_chat_scroll(&self) -> Option<ClientChatScroll> {
        mod_api::__private::check_access(
            "client_chat_scroll",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_chat_scroll()
    }
    fn client_sent_movement(&self) -> Option<ClientSentMovement> {
        mod_api::__private::check_access(
            "client_sent_movement",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_sent_movement()
    }
    fn client_player_skins(&self) -> Option<ClientPlayerSkins> {
        mod_api::__private::check_access(
            "client_player_skins",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_player_skins()
    }
    fn client_chat_messages(&self) -> Option<Vec<ClientChatMessage>> {
        mod_api::__private::check_access(
            "client_chat_messages",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_chat_messages()
    }
    fn client_player_infos(&self) -> Option<Vec<ClientPlayerInfo>> {
        mod_api::__private::check_access(
            "client_player_infos",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_player_infos()
    }
    fn client_player_info(&self, uuid: u128) -> Option<ClientPlayerInfo> {
        mod_api::__private::check_access(
            "client_player_info",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_player_info(uuid)
    }
    fn client_lectern(&self, pos: BlockPos) -> Option<ClientLectern> {
        mod_api::__private::check_access(
            "client_lectern",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_lectern(pos)
    }
    fn client_dialog_view(&self) -> Option<ClientDialogView> {
        mod_api::__private::check_access(
            "client_dialog_view",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_dialog_view()
    }
    fn client_last_disconnect(&self) -> Option<ClientDisconnect> {
        mod_api::__private::check_access(
            "client_last_disconnect",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_last_disconnect()
    }
    fn client_frame_stats(&self) -> Option<ClientFrameStats> {
        mod_api::__private::check_access(
            "client_frame_stats",
            mod_api::__private::LoadAccess::ClientSetup,
        );
        self.native_client_frame_stats()
    }
}
impl Commands for Game<'_> {
    fn refresh_commands(&mut self) {
        mod_api::__private::check_access(
            "refresh_commands",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_refresh_commands()
    }
    fn feedback(&mut self, line: Text) -> Result<(), mod_api::text::TextFormError> {
        mod_api::__private::check_access("feedback", mod_api::__private::LoadAccess::WorldOnly);
        self.native_feedback(line.try_into_engine(&())?);
        Ok(())
    }
    fn feedback_broadcast(&mut self, line: Text) -> Result<(), mod_api::text::TextFormError> {
        mod_api::__private::check_access(
            "feedback_broadcast",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_feedback_broadcast(line.try_into_engine(&())?);
        Ok(())
    }
    fn failure(&mut self, line: Text) -> Result<(), mod_api::text::TextFormError> {
        mod_api::__private::check_access("failure", mod_api::__private::LoadAccess::WorldOnly);
        self.native_failure(line.try_into_engine(&())?);
        Ok(())
    }
    fn detach_reply(&mut self) -> Option<mod_api::CommandReplyHandle> {
        mod_api::__private::check_access("detach_reply", mod_api::__private::LoadAccess::WorldOnly);
        self.native_detach_reply()
    }
    fn reply_later(
        &mut self,
        handle: mod_api::CommandReplyHandle,
        line: Text,
    ) -> Result<(), mod_api::CommandReplyRefusal> {
        mod_api::__private::check_access("reply_later", mod_api::__private::LoadAccess::WorldOnly);
        let line = line
            .try_into_engine(&())
            .map_err(|_| mod_api::CommandReplyRefusal::BadText)?;
        self.native_reply_later(handle, line)
    }
    fn run_command(&mut self, line: &str) -> bool {
        mod_api::__private::check_access("run_command", mod_api::__private::LoadAccess::WorldOnly);
        self.native_run_command(line)
    }
    fn run_command_with_output(&mut self, line: &str) -> mod_api::CommandResult {
        mod_api::__private::check_access(
            "run_command_with_output",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_run_command_with_output(line)
    }
    fn run_console_command(&mut self, line: &str) -> mod_api::CommandResult {
        mod_api::__private::check_access(
            "run_console_command",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_run_console_command(line)
    }
    fn command_info(&mut self, label: &str) -> Option<mod_api::CommandInfo> {
        mod_api::__private::check_access("command_info", mod_api::__private::LoadAccess::WorldOnly);
        self.native_command_info(label)
    }
    fn command_names(&mut self) -> Vec<String> {
        mod_api::__private::check_access(
            "command_names",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_command_names()
    }
}
impl Levels for Game<'_> {
    fn list_levels(&self) -> Vec<LevelRef> {
        mod_api::__private::check_access("list_levels", mod_api::__private::LoadAccess::WorldOnly);
        self.native_list_levels()
    }
}
impl Messages for Game<'_> {
    fn text_allowed(&self, text: &str) -> Option<bool> {
        mod_api::__private::check_access("text_allowed", mod_api::__private::LoadAccess::WorldOnly);
        self.native_text_allowed(text)
    }
    fn console_log(
        &self,
        mod_id: &str,
        level: ConsoleLevel,
        line: &str,
    ) -> Result<(), ConsoleLogRefusal> {
        mod_api::__private::check_access("console_log", mod_api::__private::LoadAccess::WorldOnly);
        self.native_console_log(mod_id, level, line)
    }
    fn broadcast(&self, line: Text) -> Result<(), mod_api::text::TextFormError> {
        mod_api::__private::check_access("broadcast", mod_api::__private::LoadAccess::WorldOnly);
        self.native_broadcast(line.try_into_engine(&())?);
        Ok(())
    }
}
impl Players for Game<'_> {
    fn server_players(&self) -> Vec<PlayerRef> {
        mod_api::__private::check_access(
            "server_players",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_server_players()
    }
    fn player_by_name(&self, name: &str) -> Option<PlayerRef> {
        mod_api::__private::check_access(
            "player_by_name",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_player_by_name(name)
    }
    fn acting_player(&self) -> Option<PlayerRef> {
        mod_api::__private::check_access(
            "acting_player",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_acting_player()
    }
    fn singleplayer_profile(&self) -> Option<GameProfile> {
        mod_api::__private::check_access(
            "singleplayer_profile",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.native_singleplayer_profile()
    }
}
impl Profiles for Game<'_> {
    fn resolve_name(&mut self, name: &str) -> ProfileResolution {
        mod_api::__private::check_access("resolve_name", mod_api::__private::LoadAccess::WorldOnly);
        profile_resolution(
            self.skin_profiles
                .borrow_mut()
                .state(&horizon_client::skins::NameOrId::Name(name.to_owned())),
        )
    }
    fn resolve_id(&mut self, id: u128) -> ProfileResolution {
        mod_api::__private::check_access("resolve_id", mod_api::__private::LoadAccess::WorldOnly);
        profile_resolution(
            self.skin_profiles
                .borrow_mut()
                .state(&horizon_client::skins::NameOrId::Id(id)),
        )
    }
}

/// The game's resolver answer as the API's: its properties become the profile's.
fn profile_resolution(resolve: horizon_client::skins::Resolve) -> ProfileResolution {
    match resolve {
        horizon_client::skins::Resolve::Pending => ProfileResolution::Pending,
        horizon_client::skins::Resolve::Done(profile) => {
            ProfileResolution::Done(profile.map(|profile| {
                GameProfile::new(
                    profile.id,
                    profile.name,
                    profile
                        .properties
                        .into_iter()
                        .map(|(name, value, signature)| {
                            ProfileProperty::new(name, value, signature)
                        })
                        .collect(),
                )
            }))
        }
    }
}

impl RuntimeLevels for Game<'_> {
    fn open(&mut self, id: &str, level: RuntimeLevel) -> Result<LevelRef, RuntimeLevelError> {
        mod_api::__private::check_access("open", mod_api::__private::LoadAccess::WorldOnly);
        self.runtime_level_open(id, level)
    }
    fn unload(&mut self, id: &str) -> Result<(), RuntimeLevelError> {
        mod_api::__private::check_access("unload", mod_api::__private::LoadAccess::WorldOnly);
        self.runtime_level_unload(id)
    }
    fn delete(&mut self, id: &str) -> Result<(), RuntimeLevelError> {
        mod_api::__private::check_access("delete", mod_api::__private::LoadAccess::WorldOnly);
        self.runtime_level_delete(id)
    }
    fn is_open(&mut self, id: &str) -> bool {
        mod_api::__private::check_access("is_open", mod_api::__private::LoadAccess::WorldOnly);
        self.runtime_level_is_open(id)
    }
    fn reset_vanilla(&mut self, seed: i64) -> Result<(), LevelResetError> {
        mod_api::__private::check_access(
            "reset_vanilla",
            mod_api::__private::LoadAccess::WorldOnly,
        );
        self.queue_level_reset(seed)
    }
    fn unload_world(&mut self, id: &str) -> Result<(), LevelUnloadError> {
        mod_api::__private::check_access("unload_world", mod_api::__private::LoadAccess::WorldOnly);
        self.queue_world_unload(id)
    }
}
impl RenderAssets for Game<'_> {
    fn model(&self, id: &Identifier) -> Result<ModelRef, ModelError> {
        mod_api::__private::check_access(
            "model",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.native_model(id)
    }
    fn block_state_model(&self, state: BlockStateId) -> Result<ModelRef, ModelError> {
        mod_api::__private::check_access(
            "block_state_model",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.native_block_state_model(horizon_world::registry::BlockStateId(state.0))
    }
    fn block_state_model_keys(
        &self,
        state: BlockState,
    ) -> Result<Vec<BakedModelAlternative>, ModelError> {
        mod_api::__private::check_access(
            "block_state_model_keys",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        let state = state
            .try_into_engine(&())
            .map_err(|_| ModelError::UnknownModel)?;
        self.pack.render.model_catalog.block_state_model_keys(state)
    }
    fn render_pipeline(&self, id: &Identifier) -> Result<RenderPipelineRef, RenderPipelineError> {
        mod_api::__private::check_access(
            "render_pipeline",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.pack.render.render_pipeline(id)
    }
    fn animation(&self, id: &Identifier) -> Option<AnimationHolder> {
        mod_api::__private::check_access(
            "animation",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.pack.render.animation(id)
    }
    fn entity_solid(&self, texture: &Identifier) -> RenderTypeRef {
        mod_api::__private::check_access(
            "entity_solid",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.dynamic_render_types.borrow_mut().intern(
            horizon_client::hud::dynamic_textures::DynamicRenderTypeKind::EntitySolid,
            texture,
        )
    }
    fn entity_cutout(&self, texture: &Identifier) -> RenderTypeRef {
        mod_api::__private::check_access(
            "entity_cutout",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.dynamic_render_types.borrow_mut().intern(
            horizon_client::hud::dynamic_textures::DynamicRenderTypeKind::EntityCutout,
            texture,
        )
    }
    fn entity_translucent(&self, texture: &Identifier) -> RenderTypeRef {
        mod_api::__private::check_access(
            "entity_translucent",
            mod_api::__private::LoadAccess::PublishedResources,
        );
        self.dynamic_render_types.borrow_mut().intern(
            horizon_client::hud::dynamic_textures::DynamicRenderTypeKind::EntityTranslucent,
            texture,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::skins::{Resolve, ResolvedProfile};

    #[test]
    fn a_resolver_answer_becomes_the_apis_profile() {
        let answer = profile_resolution(Resolve::Done(Some(ResolvedProfile {
            id: 7,
            name: "Notch".into(),
            properties: vec![("textures".into(), "value".into(), Some("signature".into()))],
        })));
        assert_eq!(
            answer,
            ProfileResolution::Done(Some(GameProfile::new(
                7,
                "Notch".into(),
                vec![ProfileProperty::new(
                    "textures".into(),
                    "value".into(),
                    Some("signature".into())
                )]
            )))
        );
        assert_eq!(
            profile_resolution(Resolve::Pending),
            ProfileResolution::Pending
        );
        assert_eq!(
            profile_resolution(Resolve::Done(None)),
            ProfileResolution::Done(None)
        );
    }
}
