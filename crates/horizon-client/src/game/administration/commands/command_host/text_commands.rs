use crate::game::{Game, commands::Target};
use horizon_client::{
    command::{
        CommandError, Context, Registries,
        args::{Coordinates, Selector},
    },
    hud_overlays::Titles,
    lan::data::component_nbt,
    scoreboard::NumberFormat,
    text::Text,
};
use horizon_core::nbt::Tag;
use horizon_gameplay::commands::{
    host::{CommandHost, R},
    text_commands::{TextCommandsHost, TitleAction},
};
use horizon_protocol::packets::play::{self, Clientbound as C};

/// The game with the player targets `/tellraw` or `/title` acts on.
pub(in crate::game) struct TextCommandTargets<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) players: Vec<Target>,
}

impl<'a, 'g> TextCommandTargets<'a, 'g> {
    pub(in crate::game) fn new(game: &'a mut Game<'g>) -> Self {
        Self {
            game,
            players: Vec::new(),
        }
    }

    fn send_title_to(&mut self, players: &[Target], action: TitleAction) {
        match action {
            TitleAction::Clear => self.game.titles_or_packet(
                players,
                Titles::clear,
                C::ClearTitles(play::Bool1 { value: false }),
            ),
            TitleAction::Reset => self.game.titles_or_packet(
                players,
                |t| {
                    t.clear();
                    t.reset_times();
                },
                C::ClearTitles(play::Bool1 { value: true }),
            ),
            TitleAction::Times {
                fade_in,
                stay,
                fade_out,
            } => self.game.titles_or_packet(
                players,
                |t| t.set_times(fade_in, stay, fade_out),
                C::SetTitlesAnimation(play::TitlesAnimation {
                    fade_in,
                    stay,
                    fade_out,
                }),
            ),
            TitleAction::Title(text) => {
                let packet = C::SetTitleText(play::Text {
                    text: component_nbt(&text.component()),
                });
                self.game
                    .titles_or_packet(players, |titles| titles.set_title(text), packet);
            }
            TitleAction::Subtitle(text) => {
                let packet = C::SetSubtitleText(play::Text {
                    text: component_nbt(&text.component()),
                });
                self.game
                    .titles_or_packet(players, |titles| titles.set_subtitle(text), packet);
            }
            TitleAction::ActionBar(text) => {
                let packet = C::SetActionBarText(play::Text {
                    text: component_nbt(&text.component()),
                });
                self.game.titles_or_packet(
                    players,
                    |titles| titles.set_overlay(text, false),
                    packet,
                );
            }
        }
    }
}

impl CommandHost for TextCommandTargets<'_, '_> {
    fn error(&self, key: &str, args: &[&dyn std::fmt::Display]) -> CommandError {
        <Game as CommandHost>::error(self.game, key, args)
    }
    fn feedback(&mut self, message: Text) {
        Game::feedback(self.game, message);
    }
    fn feedback_unbroadcast(&mut self, message: Text) {
        Game::feedback_unbroadcast(self.game, message);
    }
}

impl TextCommandsHost for TextCommandTargets<'_, '_> {
    fn registries(&self) -> &Registries {
        &self.game.ui.registries
    }
    fn select_names(&mut self, sel: &Selector) -> Vec<Text> {
        self.game
            .select(sel)
            .into_iter()
            .map(|t| self.game.where_held(t, |g| g.target_name(t)))
            .collect()
    }
    fn select_single_holder(&mut self, sel: &Selector) -> R<Option<String>> {
        let found = self.game.select(sel);
        if found.len() > 1 {
            return Err(self.error("argument.entity.toomany", &[]));
        }
        Ok(found.first().and_then(|&t| self.game.holder_name(t)))
    }
    fn source_holder(&mut self) -> Option<String> {
        self.game
            .source_entity()
            .and_then(|t| self.game.holder_name(t))
    }
    fn formatted_score(&self, holder: &str, objective: &str) -> Option<Text> {
        let board = &self.game.score.board;
        let (objective, score) = (board.objective(objective)?, board.score(holder, objective)?);
        let format = (score.number_format.clone())
            .or_else(|| objective.number_format.clone())
            .unwrap_or(NumberFormat::Styled(serde_json::json!({})));
        Some(format.format(score.value))
    }
    fn nbt_entity_data(&mut self, sel: &Selector) -> Vec<Tag> {
        let mut out = Vec::new();
        for t in self.game.select(sel) {
            if let Ok(tag) = self
                .game
                .data_of(&crate::game::commands::data::DataRef::Entity(t))
            {
                out.push(tag);
            }
        }
        out
    }
    fn nbt_storage_data(&self, id: &str) -> Tag {
        self.game.score.storage.get(id)
    }
    fn nbt_block_data(&mut self, at: &Coordinates) -> Option<Tag> {
        let pos = self.game.resolve_coords(at).map(|v| v.floor() as i32);
        self.game
            .data_of(&crate::game::commands::data::DataRef::Block(pos))
            .ok()
    }
    fn select_players(&mut self, ctx: &Context) -> R<usize> {
        let targets = self.game.entities(ctx, "targets", true)?;
        self.players = targets
            .into_iter()
            .filter(|t| matches!(t, Target::Player | Target::Guest(_)))
            .collect();
        Ok(self.players.len())
    }
    fn player_name(&self, index: usize) -> Text {
        self.game.target_name(self.players[index])
    }
    fn player_holder(&mut self, index: usize) -> Option<String> {
        self.game.holder_name(self.players[index])
    }
    fn send_system_message(&mut self, index: usize, message: Text) {
        let t = self.players[index];
        self.game
            .for_player(t, |g| g.system_message(message.clone()));
    }
    fn send_title_all(&mut self, action: TitleAction) {
        let players = self.players.clone();
        self.send_title_to(&players, action);
    }
    fn send_title_one(&mut self, index: usize, action: TitleAction) {
        let t = self.players[index];
        self.send_title_to(&[t], action);
    }
}
