//! The two names a command reads from an entity: `Entity.getDisplayName` for
//! the mobs command replies (the name as its team shows it, with the
//! `show_entity` hover and the UUID insertion) and `Nameable.getPlainTextName`
//! for the selector's `name=`.
use super::super::{Game, native_entities::target_id};
use super::{Target, left_entities::LeftEntity};
use horizon_client::{projectiles::Projectile, save::uuid_text, scoreboard::Team, text::Text};

/// `FallingBlockEntity.getTypeName` for a block id.
pub(super) fn falling_block_name(block: &str) -> Text {
    let block = Text::translate(&format!("block.{}", block.replace(':', ".")), &[]);
    Text::translate("entity.minecraft.falling_block_type", &[block])
}

impl Game<'_> {
    /// `Nameable.getPlainTextName`: `getName().getString()`, the name without
    /// the team's prefix and suffix that `getDisplayName` adds.
    pub(in crate::game) fn target_plain_name(&self, t: Target) -> String {
        if let Some(left) = self.left_entity(t) {
            return left.name.plain();
        }
        match t {
            Target::Player => self.acting_player_name().to_owned(),
            Target::Guest(conn) => self
                .command_guest(conn)
                .map_or_else(String::new, |g| g.name.clone()),
            _ => self.target_bare_name(t).plain(),
        }
    }
    /// `CommandSourceStack.getDisplayName`: the entity the command runs as
    /// (`execute as`), or the server's own source, "Server".
    pub(in crate::game) fn admin_who(&mut self) -> Text {
        match self.command_source.and_then(|s| s.entity) {
            Some(entity) => self.where_held(entity, |g| g.target_name(entity)),
            None if self.console_broadcast.is_some() => self.server_name(),
            None => self.player_display_name(),
        }
    }
    /// `Entity.getDisplayName` for the mob `id`: `PlayerTeam.formatNameForTeam`
    /// of `getName()`, then `withHoverEvent(createHoverEvent())` (a `ShowEntity`
    /// of the type, UUID and name) and `withInsertion(getStringUUID())`. A mob
    /// gets its UUID when it joins the level; one without keeps the bare name.
    pub(in crate::game) fn mob_command_name(&self, id: u32) -> Text {
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return Text::translate("entity.", &[]);
        };
        let name = m.command_name();
        let kind = horizon_client::command::args::normalize(&m.kind.id);
        display_name(&name, self.mob_team_of(m), &kind, self.persist.uuid_of(id))
    }
    /// `Entity.getName` of an entity that is no player.
    pub(super) fn target_bare_name(&self, t: Target) -> Text {
        match t {
            Target::Mob(id) => self
                .mob_by_id(id)
                .map_or_else(|| Text::translate("entity.", &[]), |m| m.command_name()),
            Target::Dragon(id) => self.dragon_name(id),
            _ => self.other_bare_name(t),
        }
    }
    /// `Entity.getDisplayName` of an entity that is no player, mob or dragon,
    /// as [`mob_command_name`](Self::mob_command_name) for a mob.
    pub(super) fn other_display_name(&self, t: Target) -> Text {
        self.named_display_name(t, &self.other_bare_name(t))
    }
    /// [`other_display_name`](Self::other_display_name) of `t`, whose `getName` is `name`.
    pub(super) fn named_display_name(&self, t: Target, name: &Text) -> Text {
        self.uuid_display_name(name, &self.target_type_cow(t), self.target_known_uuid(t))
    }
    /// The same from the entity's parts, on the team that lists its UUID (`Entity.getTeam`).
    pub(super) fn uuid_display_name(
        &self,
        name: &Text,
        kind: &str,
        uuid: Option<[i32; 4]>,
    ) -> Text {
        let team = uuid
            .filter(|_| !self.score.board.teams.is_empty())
            .and_then(|uuid| self.score.board.players_team(&uuid_text(uuid)));
        display_name(name, team, kind, uuid)
    }
    /// The display name `t` has once it is removed: `Scoreboard.entityRemoved` takes it off its
    /// team. `None` for a player and a mob, which die on their team, and for an entity that left.
    pub(super) fn removed_display_name(&self, t: Target) -> Option<Text> {
        if matches!(t, Target::Player | Target::Guest(_) | Target::Mob(_))
            || self.left_entity(t).is_some()
        {
            return None;
        }
        let name = self.target_bare_name(t);
        let kind = self.target_type_cow(t);
        Some(display_name(&name, None, &kind, self.target_known_uuid(t)))
    }
    /// `Entity.getDisplayName` of a projectile at hand, which a hit has taken off the level's list.
    pub(in crate::game) fn projectile_display_name(&self, p: &Projectile) -> Text {
        let kind = p.entity_type();
        let name = match self.persist_raw(p.id).and_then(|r| r.get("CustomName")) {
            Some(c) => {
                horizon_client::scoreboard::comp_text(&horizon_client::scoreboard::tag_to_json(c))
            }
            None => Text::translate(&format!("entity.{}", kind.replace(':', ".")), &[]),
        };
        self.uuid_display_name(&name, kind, self.known_uuid_for(p.id))
    }
    /// The UUID of an entity that is no player, `None` while it has none yet.
    pub(super) fn target_known_uuid(&self, t: Target) -> Option<[i32; 4]> {
        match t {
            // It keeps its UUID with itself.
            Target::Spawner(id) => (self.ominous_spawners.iter())
                .find(|s| s.id == id)
                .map(|s| s.uuid),
            _ => self.known_uuid_for(target_id(t)?),
        }
    }
    /// `ItemEntity.getName` of a stack without the entity's own CustomName.
    pub(super) fn item_entity_name(
        &self,
        stack: Option<&horizon_client::items::ItemStack>,
    ) -> Text {
        match stack {
            Some(stack) => self.part_item_name(stack).unwrap_or_else(|| {
                horizon_client::stations::item_name_text(&self.pack.names, stack)
            }),
            // `ItemStack.EMPTY`: the air item's name.
            None => self.pack.names.default_item_text("minecraft:air"),
        }
    }
    /// The name of an item or a falling block without a CustomName, and of a mob's type.
    pub(super) fn target_type_name(&self, t: Target) -> Text {
        match t {
            Target::Item(id) => {
                self.item_entity_name(self.dropped.iter().find(|i| i.id == id).map(|i| &i.stack))
            }
            Target::Falling(id) => {
                let block = self
                    .falling
                    .iter()
                    .find(|f| f.id == id)
                    .map(|f| &*self.res.facts().get(f.state).name)
                    .unwrap_or_default();
                falling_block_name(block)
            }
            Target::Mob(id) if let Some(m) = self.mob_by_id(id) => {
                let mut unnamed = m.clone();
                unnamed.custom_name = None;
                unnamed.custom_name_text = None;
                unnamed.command_name()
            }
            _ => Text::translate(
                &format!("entity.{}", self.target_type(t).replace(':', ".")),
                &[],
            ),
        }
    }
    /// `Entity.getDisplayName` of an entity that left its level, with the team it is on now.
    pub(super) fn left_name(&self, left: &LeftEntity) -> Text {
        display_name(
            &left.name,
            self.left_team(left),
            &left.kind,
            left.hover_uuid,
        )
    }
    /// `EnderDragon.getName`: its CustomName, else "Ender Dragon".
    fn dragon_name(&self, id: u32) -> Text {
        match self.persist_raw(id).and_then(|r| r.get("CustomName")) {
            Some(c) => {
                horizon_client::scoreboard::comp_text(&horizon_client::scoreboard::tag_to_json(c))
            }
            None => Text::translate("entity.minecraft.ender_dragon", &[]),
        }
    }
    /// `Entity.getDisplayName` for the level's dragon `id`, as
    /// [`mob_command_name`](Self::mob_command_name) for a mob: its name as its
    /// team shows it, with the `show_entity` hover and the UUID insertion.
    pub(in crate::game) fn dragon_command_name(&self, id: u32) -> Text {
        let name = self.dragon_name(id);
        // `Entity.getTeam`: the team that lists its UUID (a dragon has no owner).
        let team = self.team_with_owner(id, || None);
        display_name(
            &name,
            team,
            "minecraft:ender_dragon",
            self.persist.uuid_of(id),
        )
    }
}

/// `Entity.getDisplayName`: `PlayerTeam.formatNameForTeam` of `name`, then the
/// style of [`with_entity_hover`].
fn display_name(name: &Text, team: Option<&Team>, kind: &str, uuid: Option<[i32; 4]>) -> Text {
    let shown = match team {
        Some(team) => team.formatted_name(name.clone()),
        None => name.clone(),
    };
    match uuid {
        Some(uuid) => with_entity_hover(shown, kind, uuid, name),
        None => shown,
    }
}

/// `Entity.getDisplayName`'s style: `withHoverEvent(createHoverEvent())` (a
/// `ShowEntity` of the type, UUID and name) and `withInsertion(getStringUUID())`.
fn with_entity_hover(shown: Text, kind: &str, uuid: [i32; 4], name: &Text) -> Text {
    let uuid = horizon_client::save::uuid_text(uuid);
    // `withStyle` replaces the hover and insertion that a CustomName brings.
    let mut component = shown.component();
    let own = (component.as_object_mut()).is_some_and(|fields| {
        fields.remove("hover_event").is_some() | fields.remove("insertion").is_some()
    });
    let shown = if own {
        shown.with_component(component)
    } else {
        shown
    };
    shown.with_component_fields(vec![
        (
            "hover_event".into(),
            serde_json::json!({"action": "show_entity", "id": kind, "uuid": uuid,
                "name": name.component()}),
        ),
        ("insertion".into(), uuid.into()),
    ])
}
