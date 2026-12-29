//! Mod operations on the same board used by commands, region snapshots, saves and player sync.
use super::{
    Game,
    api_values::TryIntoApi,
    commands::Target,
    native_entity_view_data::{fits_frame, network_encodable},
    native_teams::saves_intact,
};
use horizon_client::{lan::scoreboard::wire_number_format, scoreboard as sb, text::Text};
use horizon_core::nbt::{Limits, Tag, within_depth};
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::{
    __private::game::{Fields, objective_ref},
    DisplaySlot, ObjectiveRef, ObjectiveRenderType, ObjectiveSettings, ScoreEntry, ScoreHolder,
    ScoreRow, ScoreboardError as Error, WorldEpoch,
};
use std::borrow::Cow;

pub(super) fn saved_component(component: &sb::Comp) -> Result<Tag, Error> {
    let tag = sb::component_tag(component);
    // The scoreboard file nests a component under root, data, the list and its entry.
    if !within_depth(&tag, Limits::default().max_depth - 4) || !network_encodable(&tag) {
        return Err(Error::NotEncodable);
    }
    Ok(tag)
}

pub(super) fn score_row(holder: &str, score: &sb::Score) -> ScoreRow {
    ScoreRow::new(
        holder.to_owned(),
        score.value,
        score
            .display
            .as_ref()
            .map(|d| super::native_client_session::api_text(&sb::comp_text(d))),
    )
}

pub(super) fn render_type(render: sb::RenderType) -> ObjectiveRenderType {
    match render {
        sb::RenderType::Integer => ObjectiveRenderType::Integer,
        sb::RenderType::Hearts => ObjectiveRenderType::Hearts,
    }
}

impl Game<'_> {
    fn scoreboard_epoch(&self) -> Result<WorldEpoch, Error> {
        if !self.is_logical_server() || self.remote.is_some() {
            return Err(Error::Unavailable);
        }
        self.native_lifecycle.epoch().ok_or(Error::Unavailable)
    }

    fn objective_index(&self, handle: ObjectiveRef) -> Result<usize, Error> {
        let fields = handle.fields();
        if self.scoreboard_epoch()? != fields.epoch {
            return Err(Error::Stale);
        }
        self.score
            .board
            .objectives
            .iter()
            .position(|o| o.has_instance(fields.instance))
            .ok_or(Error::Stale)
    }

    pub(super) fn objective(&self, name: &str) -> Option<ObjectiveRef> {
        let epoch = self.scoreboard_epoch().ok()?;
        Some(objective_ref(
            epoch,
            self.score.board.objective(name)?.instance(),
        ))
    }

    pub(super) fn objectives(&self) -> Vec<ObjectiveRef> {
        let Ok(epoch) = self.scoreboard_epoch() else {
            return Vec::new();
        };
        self.score
            .board
            .objectives
            .iter()
            .map(|o| objective_ref(epoch, o.instance()))
            .collect()
    }

    pub(super) fn add_objective(
        &mut self,
        name: &str,
        criteria: &str,
    ) -> Result<ObjectiveRef, Error> {
        let epoch = self.scoreboard_epoch()?;
        if name.is_empty()
            || !name
                .chars()
                .all(horizon_command::Reader::is_allowed_in_unquoted)
        {
            return Err(Error::InvalidName);
        }
        if !saves_intact(name) || !saves_intact(criteria) {
            return Err(Error::NotEncodable);
        }
        let criteria = sb::criteria_by_name(criteria, &self.ui.registries)
            .ok()
            .flatten()
            .ok_or(Error::UnknownCriteria)?;
        if !saves_intact(&criteria) {
            return Err(Error::NotEncodable);
        }
        self.load_scoreboard();
        let board = &mut self.score.board;
        if !board.add_objective(
            name,
            &criteria,
            sb::literal(name),
            sb::criteria_render_type(&criteria),
            false,
            None,
        ) {
            return Err(Error::NameTaken);
        }
        let instance = board.objective(name).unwrap().instance();
        self.sync_score_registries();
        Ok(objective_ref(epoch, instance))
    }

    pub(super) fn objective_settings(
        &self,
        handle: ObjectiveRef,
    ) -> Result<ObjectiveSettings, Error> {
        let o = &self.score.board.objectives[self.objective_index(handle)?];
        Ok(ObjectiveSettings::new(
            o.name.clone(),
            o.criteria.clone(),
            sb::criteria_read_only(&o.criteria),
            o.display_text().try_into_api()?,
            render_type(o.render_type),
            o.display_auto_update,
        ))
    }

    pub(super) fn objective_set_display_name(
        &mut self,
        handle: ObjectiveRef,
        name: Text,
    ) -> Result<(), Error> {
        let index = self.objective_index(handle)?;
        let name = name.component();
        let objective = &mut self.score.board.objectives[index];
        let display = saved_component(&name)?;
        if !fits_frame(&C::SetObjective(play::SetObjective {
            name: objective.name.clone(),
            method: 2,
            display: Some((
                display,
                i32::from(objective.render_type == sb::RenderType::Hearts),
                wire_number_format(objective.number_format.as_ref()),
            )),
        })) {
            return Err(Error::NotEncodable);
        }
        objective.display_name = name;
        Ok(())
    }

    pub(super) fn objective_set_render_type(
        &mut self,
        handle: ObjectiveRef,
        render: ObjectiveRenderType,
    ) -> Result<(), Error> {
        let index = self.objective_index(handle)?;
        self.score.board.objectives[index].render_type = match render {
            ObjectiveRenderType::Integer => sb::RenderType::Integer,
            ObjectiveRenderType::Hearts => sb::RenderType::Hearts,
            _ => return Err(Error::Unavailable),
        };
        Ok(())
    }

    pub(super) fn objective_set_display_auto_update(
        &mut self,
        handle: ObjectiveRef,
        enabled: bool,
    ) -> Result<(), Error> {
        let index = self.objective_index(handle)?;
        self.score.board.objectives[index].display_auto_update = enabled;
        Ok(())
    }

    pub(super) fn objective_remove(&mut self, handle: ObjectiveRef) -> Result<(), Error> {
        let name = self.score.board.objectives[self.objective_index(handle)?]
            .name
            .clone();
        self.score.board.remove_objective(&name);
        self.sync_score_registries();
        Ok(())
    }

    pub(super) fn display_objective(&self, slot: DisplaySlot) -> Option<ObjectiveRef> {
        let epoch = self.scoreboard_epoch().ok()?;
        let objective = self.score.board.display_objective(&slot.id())?;
        Some(objective_ref(epoch, objective.instance()))
    }

    pub(super) fn set_display_objective(
        &mut self,
        slot: DisplaySlot,
        objective: Option<ObjectiveRef>,
    ) -> Result<bool, Error> {
        self.scoreboard_epoch()?;
        self.load_scoreboard();
        let index = objective.map(|o| self.objective_index(o)).transpose()?;
        let board = &mut self.score.board;
        let slot = slot.id();
        let name = index.map(|i| &board.objectives[i].name);
        if board.display.get(&slot) == name {
            return Ok(false);
        }
        if let Some(name) = name {
            board.display.insert(slot, name.clone());
        } else {
            board.display.remove(&slot);
        }
        Ok(true)
    }

    /// A read never mints a UUID. A live, as-yet unkeyed entity has no score, not a stale handle.
    pub(super) fn score_holder<'a>(
        &self,
        holder: &'a ScoreHolder,
    ) -> Result<Option<Cow<'a, str>>, Error> {
        let key = match holder {
            ScoreHolder::Name(name) => Cow::Borrowed(name.as_str()),
            ScoreHolder::Player(player) => {
                Cow::Owned(self.player_name(*player).ok_or(Error::UnknownHolder)?)
            }
            ScoreHolder::Entity(entity) => match self.native_entity_target(*entity) {
                Some(Target::Player) => Cow::Owned(self.acting_player_name().to_owned()),
                Some(Target::Guest(conn)) => Cow::Owned(
                    self.command_guest(conn)
                        .ok_or(Error::UnknownHolder)?
                        .name
                        .clone(),
                ),
                target => {
                    let Some(uuid) = self.entity_known_uuid(*entity) else {
                        return target.map(|_| None).ok_or(Error::UnknownHolder);
                    };
                    if target.is_none()
                        && let Some(player) = self.player(uuid).filter(|p| p.entity() == *entity)
                    {
                        Cow::Owned(self.player_name(player).ok_or(Error::UnknownHolder)?)
                    } else {
                        Cow::Owned(horizon_protocol::crypto::uuid_string(uuid))
                    }
                }
            },
            _ => return Err(Error::UnknownHolder),
        };
        if key.is_empty() {
            return Err(Error::UnknownHolder);
        }
        if !saves_intact(&key) {
            return Err(Error::NotEncodable);
        }
        Ok(Some(key))
    }

    /// Both scores and team membership use the very same holder keys.
    pub(super) fn score_holder_for_write<'a>(
        &mut self,
        holder: &'a ScoreHolder,
    ) -> Result<Cow<'a, str>, Error> {
        if let Some(key) = self.score_holder(holder)? {
            return Ok(key);
        }
        let ScoreHolder::Entity(entity) = holder else {
            return Err(Error::UnknownHolder);
        };
        let target = self
            .native_entity_target(*entity)
            .ok_or(Error::UnknownHolder)?;
        Ok(Cow::Owned(
            self.holder_name(target).ok_or(Error::UnknownHolder)?,
        ))
    }

    pub(super) fn scoreboard_scores(
        &self,
        objective: ObjectiveRef,
    ) -> Result<Vec<ScoreRow>, Error> {
        let board = &self.score.board;
        let name = &board.objectives[self.objective_index(objective)?].name;
        Ok(board
            .scores_for(name)
            .map(|(h, s)| score_row(h, s))
            .collect())
    }

    pub(super) fn score_value(&self, entry: &ScoreEntry) -> Result<Option<i32>, Error> {
        let o = &self.score.board.objectives[self.objective_index(entry.objective)?];
        let Some(key) = self.score_holder(&entry.holder)? else {
            return Ok(None);
        };
        Ok(self.score.board.score(&key, &o.name).map(|s| s.value))
    }

    fn writable_objective(&self, entry: &ScoreEntry) -> Result<usize, Error> {
        let index = self.objective_index(entry.objective)?;
        if sb::criteria_read_only(&self.score.board.objectives[index].criteria) {
            return Err(Error::ReadOnly);
        }
        Ok(index)
    }

    fn write_score(
        &mut self,
        entry: &ScoreEntry,
        change: impl FnOnce(i32) -> i32,
    ) -> Result<i32, Error> {
        let index = self.writable_objective(entry)?;
        let key = self.score_holder_for_write(&entry.holder)?;
        let display = if self.score.board.objectives[index].display_auto_update {
            let target = match entry.holder {
                ScoreHolder::Player(p) => self.native_entity_target(p.entity()),
                ScoreHolder::Entity(e) => self.native_entity_target(e),
                _ => None,
            };
            target.and_then(|t| self.holder_for(t)?.display)
        } else {
            None
        };
        let board = &mut self.score.board;
        let name = board.objectives[index].name.clone();
        let old = board.score(&key, &name);
        let created = old.is_none();
        let value = change(old.map_or(0, |s| s.value));
        let shown = display
            .as_ref()
            .or_else(|| old.and_then(|s| s.display.as_ref()));
        let format = old.and_then(|s| s.number_format.as_ref());
        if (shown.is_some() || format.is_some())
            && !fits_frame(&C::SetScore(play::SetScore {
                owner: key.to_string(),
                objective: name.clone(),
                score: value,
                display: shown.map(saved_component).transpose()?,
                number_format: wire_number_format(format),
            }))
        {
            return Err(Error::NotEncodable);
        }
        board.set_with(&key, &name, value, display.as_ref());
        if created {
            self.sync_score_registries();
        }
        Ok(value)
    }

    pub(super) fn set_score(&mut self, entry: &ScoreEntry, value: i32) -> Result<(), Error> {
        self.write_score(entry, |_| value).map(|_| ())
    }

    pub(super) fn change_score(&mut self, entry: &ScoreEntry, amount: i32) -> Result<i32, Error> {
        self.write_score(entry, |v| v.wrapping_add(amount))
    }

    pub(super) fn reset_score(&mut self, entry: &ScoreEntry) -> Result<bool, Error> {
        // The reset command takes getObjective, unlike set and add's getWritableObjective.
        let index = self.objective_index(entry.objective)?;
        let Some(key) = self.score_holder(&entry.holder)? else {
            return Ok(false);
        };
        let board = &mut self.score.board;
        let name = &board.objectives[index].name;
        if board.score(&key, name).is_none() {
            return Ok(false);
        }
        let name = name.clone();
        board.reset_one(&key, &name);
        self.sync_score_registries();
        Ok(true)
    }
}
