use super::super::data::DataRef;
use crate::game::{Dim, Game};
use horizon_client::{command_storage::CommandStorage, nbt_path::NbtPath, text::Text};
use horizon_core::nbt::{SavedOrder, SavedTag, Tag};
use horizon_gameplay::commands::{
    data::DataHost,
    host::{CommandHost, R},
};

/// The game, acting on one data accessor: what `/data` reads and writes.
pub(in crate::game) struct DataTarget<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) target: DataRef,
    /// The level the command runs in, which the target need not be in.
    pub(in crate::game) home: Dim,
}

impl<'g> DataTarget<'_, 'g> {
    fn in_command_level<T>(&mut self, f: impl FnOnce(&mut Game<'g>) -> R<T>) -> R<T> {
        let back = self.game.enter_command_level(self.home);
        let result = f(self.game);
        if let Some(back) = back {
            self.game.enter_command_level(back);
        }
        result
    }
}

impl CommandHost for DataTarget<'_, '_> {
    fn error(
        &self,
        key: &str,
        args: &[&dyn std::fmt::Display],
    ) -> horizon_client::command::CommandError {
        <Game as CommandHost>::error(self.game, key, args)
    }
    fn feedback(&mut self, message: Text) {
        Game::feedback(self.game, message);
    }
    fn feedback_unbroadcast(&mut self, message: Text) {
        Game::feedback_unbroadcast(self.game, message);
    }
}

impl DataHost for DataTarget<'_, '_> {
    fn storage_target(&mut self) -> Option<(&mut CommandStorage, &str)> {
        let DataRef::Storage(id) = &self.target else {
            return None;
        };
        Some((&mut self.game.score.storage, id))
    }
    fn tracks_order(&mut self) -> bool {
        matches!(&self.target, DataRef::Storage(_) | DataRef::Entity(_))
    }
    fn saved_data_of(&mut self) -> R<SavedTag> {
        Game::saved_data_of(self.game, &self.target)
    }
    fn set_saved_data_of(&mut self, data: SavedTag) -> R<()> {
        Game::set_saved_data_of(self.game, &self.target, data)
    }
    fn saved_source_data(&mut self, ctx: &horizon_client::command::Context) -> R<SavedTag> {
        self.in_command_level(|g| {
            let source = g.data_ref(ctx, 1)?;
            g.saved_data_of(&source)
        })
    }
    fn data_of(&mut self) -> R<Tag> {
        Game::data_of(self.game, &self.target)
    }
    fn set_data_of(&mut self, tag: Tag) -> R<()> {
        Game::set_data_of(self.game, &self.target, tag)
    }
    fn modified_text(&self) -> Text {
        Game::modified_text(self.game, &self.target)
    }
    fn query_data(&mut self) -> R<(Tag, Option<SavedOrder>)> {
        if matches!(self.target, DataRef::Entity(t) if !t.is_player()) {
            let saved = self.saved_data_of()?;
            let order = saved.order().clone();
            Ok((saved.into_value(), Some(order)))
        } else {
            self.data_of().map(|tag| (tag, None))
        }
    }
    fn query_text(&self, data: &Tag, path: Option<&NbtPath>, order: Option<&SavedOrder>) -> Text {
        Game::query_text(self.game, &self.target, data, path, order)
    }
    fn get_text(&self, path: &NbtPath, scale: f64, value: i32) -> Text {
        Game::get_text(self.game, &self.target, path, scale, value)
    }
    fn path_arg(&self, ctx: &horizon_client::command::Context, name: &str) -> R<NbtPath> {
        Game::path_arg(self.game, ctx, name)
    }
    fn system_feedback(&mut self, message: Text) {
        Game::system_feedback(self.game, message);
    }
    fn source_data(&mut self, ctx: &horizon_client::command::Context) -> R<Tag> {
        self.in_command_level(|g| {
            let source = g.data_ref(ctx, 1)?;
            g.data_of(&source)
        })
    }
    fn compute_source(&mut self, ctx: &horizon_client::command::Context, integer: bool) -> R<Tag> {
        self.in_command_level(|g| {
            let compute = g.compute_context(ctx)?;
            let registry = if integer {
                "minecraft:context_int_provider"
            } else {
                "minecraft:context_float_provider"
            };
            let (_, provider) = g.provider_arg(ctx, registry)?;
            if integer {
                // ContextIntProvider.getInt: an ArithmeticException reads as 0.
                let value = g.provider_int(&provider, &compute, 0).unwrap_or(0);
                Ok(Tag::Int(value))
            } else {
                // ContextFloatProvider.getFloat: a failure or a non-finite
                // value reads as 0.
                let value = g.provider_float(&provider, &compute, 0).unwrap_or(0.0);
                let value = if value.is_finite() { value } else { 0.0 };
                Ok(Tag::Float(value.to_bits()))
            }
        })
    }
    fn modify_data(&mut self, ctx: &horizon_client::command::Context) -> R<i32> {
        Game::cmd_data_modify(self.game, ctx, self.target.clone(), self.home)
    }
    fn keep_unsaved_storage(&mut self, data: Tag) {
        if let DataRef::Storage(id) = &self.target {
            self.game.score.storage.set_unsaved(id, data);
        }
    }
}
