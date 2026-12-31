//! `/tellraw` (TellRawCommand) and `/title` (TitleCommand).
use super::{Context, Game, R, Target, command_host::text_commands::TextCommandTargets};
use horizon_client::{hud_overlays::Titles, text::Text};
use horizon_protocol::packets::play::Clientbound as C;

impl Game<'_> {
    /// `ComponentArgument.getResolvedComponent` for the source
    /// (`ResolutionContext.create(source)`), selectors joined by
    /// ComponentUtils.DEFAULT_SEPARATOR.
    pub(in crate::game) fn component_arg(&mut self, ctx: &Context, name: &str) -> R<Text> {
        let mut host = TextCommandTargets::new(self);
        horizon_gameplay::commands::text_commands::component_arg(&mut host, ctx, name)
    }

    /// `ComponentArgument.getResolvedComponent` as the component tree a boss
    /// bar, objective, score or team stores.
    pub(in crate::game) fn resolve_stored_component(
        &mut self,
        value: serde_json::Value,
    ) -> R<serde_json::Value> {
        let mut host = TextCommandTargets::new(self);
        horizon_gameplay::commands::text_commands::resolve_stored_component(&mut host, value)
    }

    /// `TextDisplay.readAdditionalSaveData` on a server level: the saved text
    /// resolves once, here at load, against the display itself as the
    /// command source (`createCommandSourceStackForNameResolution`), and the
    /// resolved component is what is kept and sent from then on.
    pub(in crate::game) fn resolve_loaded_text_display(&mut self, id: u32, kind: &str) {
        use horizon_core::nbt::Tag;
        if kind != "minecraft:text_display" {
            return;
        }
        let Some(raw) = self.persist.raw.get(&id).cloned() else {
            return;
        };
        let Some(text_tag) = raw.get("text").cloned() else {
            return;
        };
        // A plain string is a literal (`ComponentSerialization`'s string branch), even one
        // that holds JSON: nothing in it resolves.
        if !matches!(text_tag, Tag::Compound(_) | Tag::List(_)) {
            return;
        }
        let value = horizon_client::scoreboard::tag_to_json(&text_tag);
        let position = horizon_client::entity_nbt::position(&raw).unwrap_or_default();
        let source = super::execute::Source {
            entity: Some(Target::Other(id)),
            pos: [position.x, position.y, position.z],
            rot: horizon_client::entity_nbt::rotation(&raw),
            ..self.server_source()
        };
        let resolved = self.with_source(source, move |g| {
            let holder = g.holder_name(Target::Other(id));
            let mut host = TextCommandTargets::new(g);
            horizon_gameplay::commands::text_commands::resolve_display_json(
                &mut host,
                value,
                holder.as_deref(),
                0,
            )
        });
        // `TextDisplay.readAdditionalSaveData` catches a failed resolution
        // (a score name matching several entities) and leaves the text
        // unset: the display's default empty component, not the raw tree.
        let (resolved, changed) = match resolved {
            Err(_) => (serde_json::json!({ "text": "" }), true),
            Ok(pair) => pair,
        };
        if !changed {
            return;
        }
        if let Some(Tag::Compound(fields)) = self.persist.raw.get_mut(&id) {
            fields.insert(
                "text".into(),
                horizon_client::scoreboard::component_tag(&resolved),
            );
        }
    }

    /// `SignBlockEntity.loadAdditional` on a server level: the lines of a sign
    /// with `allow_op_features` resolve as it loads (`resolveLines`), with the
    /// sign as the command source (`createCommandSourceStack`: the block's
    /// centre, no entity). A line that fails to resolve stays as it was saved.
    /// Signs read with their chunk have no level yet and don't come here.
    pub(in crate::game) fn resolve_loaded_sign(
        &mut self,
        pos: [i32; 3],
        entity: &mut horizon_client::chunk::block_entity::BlockEntity,
    ) {
        use horizon_core::nbt::Tag;
        let horizon_client::chunk::block_entity::BlockEntity::Sign(sign) = entity else {
            return;
        };
        if !sign.allow_op_features {
            return;
        }
        let source = super::execute::Source {
            entity: None,
            pos: pos.map(|axis| f64::from(axis) + 0.5),
            rot: [0.0, 0.0],
            ..self.server_source()
        };
        self.with_source(source, |game| {
            for side in [&mut sign.front, &mut sign.back] {
                side.modify_lines(|line| {
                    // A plain string is a literal: nothing in it resolves.
                    if !matches!(line, Tag::Compound(_) | Tag::List(_)) {
                        return None;
                    }
                    let value = horizon_client::scoreboard::tag_to_json(line);
                    // A selector that doesn't parse has nothing to resolve to.
                    if horizon_gameplay::commands::text_commands::invalid_selector(
                        &value,
                        &game.ui.registries,
                    )
                    .is_some()
                    {
                        return None;
                    }
                    let mut host = TextCommandTargets::new(game);
                    match horizon_gameplay::commands::text_commands::resolve_display_json(
                        &mut host, value, None, 0,
                    ) {
                        Ok((resolved, true)) => {
                            Some(horizon_client::scoreboard::component_tag(&resolved))
                        }
                        _ => None,
                    }
                });
            }
        });
    }

    pub(super) fn cmd_tellraw(&mut self, ctx: &Context) -> R<i32> {
        let mut host = TextCommandTargets::new(self);
        horizon_gameplay::commands::text_commands::tellraw(&mut host, ctx)
    }

    pub(super) fn cmd_title(&mut self, ctx: &Context) -> R<i32> {
        let mut host = TextCommandTargets::new(self);
        horizon_gameplay::commands::text_commands::title(&mut host, ctx)
    }

    /// TitleCommand's `connection.send` for each player: a guest is sent the
    /// packet, the window's own player shows it.
    pub(super) fn titles_or_packet(
        &mut self,
        players: &[Target],
        local: impl FnOnce(&mut Titles),
        packet: C,
    ) {
        let mut local = Some(local);
        for &t in players {
            match t {
                Target::Player if self.lan_acting.is_some() => {
                    self.guest_packets.push(packet.clone());
                }
                Target::Player => {
                    if let Some(local) = local.take() {
                        local(&mut self.titles);
                    }
                }
                Target::Guest(conn) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[path = "text_commands_tests.rs"]
mod text_commands_tests;
