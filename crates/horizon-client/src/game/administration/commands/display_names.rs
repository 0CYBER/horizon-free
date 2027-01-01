//! The two names a command reads from an entity: `Entity.getDisplayName` for
//! the mobs command replies (the name as its team shows it, with the
//! `show_entity` hover and the UUID insertion) and `Nameable.getPlainTextName`
//! for the selector's `name=`.
use super::super::Game;
use super::{Target, left_entities::LeftEntity};
use horizon_client::text::Text;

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
            Target::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map_or_else(String::new, |m| m.command_name().plain()),
            Target::Dragon(id) => self.dragon_name(id).plain(),
            // No other entity's name is team-formatted.
            other => self.target_name(other).plain(),
        }
    }
    /// `CommandSourceStack.getDisplayName`: the entity the command runs as
    /// (`execute as`), or the server's own source, "Server".
    pub(in crate::game) fn admin_who(&self) -> Text {
        match self.command_source.and_then(|s| s.entity) {
            Some(entity) => self.target_name(entity),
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
        let shown = match self.mob_team_of(m) {
            Some(team) => team.formatted_name(name.clone()),
            None => name.clone(),
        };
        let Some(uuid) = self.persist.uuid_of(id) else {
            return shown;
        };
        let kind = horizon_client::command::args::normalize(&m.kind.id);
        with_entity_hover(shown, &kind, uuid, &name)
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
    /// `Entity.getName` of a mob, the dragon or an entity whose name no team formats.
    pub(super) fn target_bare_name(&self, t: Target) -> Text {
        match t {
            Target::Mob(id) => self
                .mob_by_id(id)
                .map_or_else(Text::empty, |m| m.command_name()),
            Target::Dragon(id) => self.dragon_name(id),
            _ => self.target_name(t),
        }
    }
    /// `Entity.getDisplayName` of an entity that left its level, with the team it is on now.
    pub(super) fn left_name(&self, left: &LeftEntity) -> Text {
        let Some(uuid) = left.hover_uuid else {
            return left.name.clone();
        };
        let shown = match self.left_team(left) {
            Some(team) => team.formatted_name(left.name.clone()),
            None => left.name.clone(),
        };
        with_entity_hover(shown, &left.kind, uuid, &left.name)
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
        let shown = match self.team_with_owner(id, || None) {
            Some(team) => team.formatted_name(name.clone()),
            None => name.clone(),
        };
        let Some(uuid) = self.persist.uuid_of(id) else {
            return shown;
        };
        with_entity_hover(shown, "minecraft:ender_dragon", uuid, &name)
    }
}

/// `Entity.getDisplayName`'s style: `withHoverEvent(createHoverEvent())` (a
/// `ShowEntity` of the type, UUID and name) and `withInsertion(getStringUUID())`.
fn with_entity_hover(shown: Text, kind: &str, uuid: [i32; 4], name: &Text) -> Text {
    let uuid = horizon_client::save::uuid_text(uuid);
    shown.with_component_fields(vec![
        (
            "hover_event".into(),
            serde_json::json!({"action": "show_entity", "id": kind, "uuid": uuid,
                "name": name.component()}),
        ),
        ("insertion".into(), uuid.into()),
    ])
}
