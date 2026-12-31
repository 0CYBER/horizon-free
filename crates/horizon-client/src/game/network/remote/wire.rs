//! Sending packets and turning wire values (effects, item stacks) into the game's.

use super::*;

/// What the movement and input packets that left last told the server.
#[derive(Clone, Copy, Default)]
pub(in crate::game) struct SentPose {
    position: Option<[f64; 3]>,
    rotation: Option<(f32, f32)>,
    on_ground: bool,
    sneak: bool,
}

impl SentPose {
    /// A replaced player: no position or look sent yet, but the server still holds the input
    /// it was last told of, which isn't sent again.
    pub(super) fn replaced(self) -> Self {
        Self {
            sneak: self.sneak,
            ..Self::default()
        }
    }
    /// The server's new player holds no sneak key until it is told again.
    pub(super) fn released(self) -> Self {
        Self {
            sneak: false,
            ..self
        }
    }
    /// The packet a mod's `send_packet` carries, if it speaks of the player's movement.
    pub(in crate::game) fn of_mod_packet(packet: &mod_api::ServerboundPlayPacket) -> Option<S> {
        if packet.id.namespace() != "minecraft" {
            return None;
        }
        let id = horizon_protocol::ids::play::serverbound::NAMES
            .iter()
            .position(|name| *name == packet.id.path())?;
        let packet = S::decode(id as i32, &packet.body).ok()?;
        Self::default().record(&packet, false).then_some(packet)
    }
    /// Takes in `packet`; false when it says nothing of the player's movement. `legacy` is a
    /// 26.2 or older server, whose teleport answer goes with a move off the ground.
    fn record(&mut self, packet: &S, legacy: bool) -> bool {
        let flags = match packet {
            S::MovePlayerPosRot(p) => {
                self.position = Some([p.x, p.y, p.z]);
                self.rotation = Some((p.yaw, p.pitch));
                p.flags
            }
            S::MovePlayerPos(p) => {
                self.position = Some([p.x, p.y, p.z]);
                p.flags
            }
            S::MovePlayerRot(p) => {
                self.rotation = Some((p.yaw, p.pitch));
                p.flags
            }
            S::MovePlayerStatus(p) => p.flags,
            // The answer to a teleport says where the player is, but not if it stands.
            S::AcceptTeleportation(p) => {
                self.position = Some([p.x, p.y, p.z]);
                self.rotation = Some((p.yaw, p.pitch));
                self.on_ground &= !legacy;
                return true;
            }
            // The server takes the look from a use of an item too.
            S::UseItem(p) => {
                self.rotation = Some((p.yaw, p.pitch));
                return true;
            }
            S::PlayerInput(p) => {
                self.sneak = p.flags & SHIFT_INPUT != 0;
                return true;
            }
            _ => return false,
        };
        self.on_ground = flags & 1 != 0;
        true
    }

    /// `([x, y, z], (yaw, pitch), on_ground, sneak)`; none until both a position and a
    /// rotation have left.
    pub(in crate::game) fn read(self) -> Option<([f64; 3], (f32, f32), bool, bool)> {
        Some((self.position?, self.rotation?, self.on_ground, self.sneak))
    }
}

impl Remote {
    fn legacy_movement(&self) -> bool {
        self.session
            .server_version()
            .at_most(horizon_protocol::adapter::ServerVersion::V26_2)
    }
}

impl Game<'_> {
    /// `Hud.onDisconnected`, from `Minecraft.disconnect` and `clearClientLevel`
    /// (a proxy's reconfiguration too), but the chat: joining clears it and a
    /// reconfiguration keeps it (`ChatComponent.storeState`).
    pub(super) fn hud_disconnected_body(&mut self) {
        self.score.clear_sidebar_cache();
        self.tab_list.reset();
        self.boss_overlay.reset();
        self.adv.toasts.clear();
        self.debug_charts.reset();
        self.titles.clear();
        self.titles.reset_times();
        self.end_chat_peek();
    }

    /// Whether this action was queued, including the carried-slot check before the action.
    pub(super) fn send_body(&self, packet: S) -> bool {
        if self.remote.is_some() {
            // MultiPlayerGameMode's attack, interact, useItem, useItemOn, releaseUsingItem, dropItem and
            // piercingAttack run ensureHasSentCarriedItem before their packet: a slot the number keys
            // chose this tick goes out first. A miss, a dig's start or a swap waits for the next tick.
            if let S::Attack(_) | S::Interact(_) | S::UseItem(_) | S::UseItemOn(_) = &packet {
                self.remote_send_carried();
            } else if let S::PlayerAction(a) = &packet
                && matches!(a.action, 4 | 5 | 6 | 9)
            {
                self.remote_send_carried();
            }
            return self.send_play(packet);
        }
        false
    }
    /// A packet that left outside `send_play_body`.
    pub(in crate::game) fn note_sent_movement(&self, packet: &S) {
        if let Some(remote) = self.remote.as_ref() {
            let mut sent = remote.sent_movement.get();
            if sent.record(packet, remote.legacy_movement()) {
                remote.sent_movement.set(sent);
            }
        }
    }
    /// `Connection.send` for the game's play packets: a mod may cancel one
    /// (`client_packet_send`), and the server never hears of it. True when queued.
    pub(super) fn send_play_body(&self, packet: S) -> bool {
        let Some(remote) = &self.remote else {
            return false;
        };
        if self.client_packet_send_canceled(&packet) {
            return false;
        }
        if let S::ContainerClick(click) = &packet {
            self.observe_container_click(click, &remote.builtin);
        }
        let mut sent = remote.sent_movement.get();
        let moved = sent.record(&packet, remote.legacy_movement());
        let queued = remote.session.try_send(packet);
        if queued && moved {
            remote.sent_movement.set(sent);
        }
        queued
    }
    pub(super) fn send_action_body(&self, action: i32) {
        self.send(S::PlayerAction(play::PlayerAction {
            action,
            pos: [0; 3],
            direction: 0,
            sequence: 0,
        }));
    }
    /// `LocalPlayer.isShiftKeyDown` (and so `isSecondaryUseActive`): the input as of the player's
    /// last tick (`input.keyPresses`, what the last ServerboundPlayerInputPacket said), not the key
    /// now: a sneak pressed in the frame of a click acts from the next tick, as on the server.
    pub(super) fn remote_shift_down_body(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|r| r.last_input & SHIFT_INPUT != 0)
    }
    pub(super) fn next_sequence_body(&mut self) -> i32 {
        let r = self.remote.as_mut().expect("remote");
        r.sequence += 1;
        r.sequence
    }
    pub(super) fn item_name_body(&self, id: i32) -> Arc<str> {
        let r = self.remote.as_ref().expect("remote");
        Arc::from(
            r.builtin
                .get("minecraft:item")
                .and_then(|i| i.name(id))
                .unwrap_or("minecraft:air"),
        )
    }
    /// The server's network id of a mob effect (`brewing::EFFECTS` id).
    pub(super) fn remote_effect_network_id_body(&self, effect: &str) -> Option<i32> {
        let r = self.remote.as_ref()?;
        r.builtin
            .get("minecraft:mob_effect")?
            .id(&format!("minecraft:{effect}"))
    }
    /// A mob effect's network id as the effect (`brewing::EFFECTS` id).
    pub(super) fn remote_effect_id_body(&self, effect: i32) -> Option<&'static str> {
        self.remote_effect_def(effect).map(|def| def.id)
    }
    pub(super) fn remote_effect_def_body(
        &self,
        effect: i32,
    ) -> Option<&'static horizon_client::brewing::EffectDef> {
        let r = self.remote.as_ref()?;
        let name = r.builtin.get("minecraft:mob_effect")?.name(effect)?;
        horizon_client::brewing::effect(name)
    }
    /// ClientPacketListener.handleRemoveMobEffect (`LivingEntity.removeEffectNoUpdate`), on the
    /// player itself or on a mob it rides or rode.
    pub(super) fn remote_remove_effect_body(&mut self, p: &play::RemoveMobEffect) {
        let Some(def) = self.remote_effect_def(p.effect) else {
            return;
        };
        if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
            self.potions.effects.list.retain(|e| e.id != def.id);
        } else if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
            let id = horizon_client::brewing::namespaced(def.id);
            m.extra.effects.retain(|e| e.id != id);
            m.extra.ambient_effects.retain(|x| *x != id);
            m.extra.hidden_effects.retain(|x| *x != id);
        }
    }
    /// ClientPacketListener.handleUpdateMobEffect (`LivingEntity.forceAddEffect`): the effect
    /// replaces any of its kind, on the player itself or on a mob. A server sends a mob's effects
    /// to its riders (`ServerPlayer.startRiding`, `LivingEntity.sendEffectToPassengers`), whose
    /// client moves it by them.
    pub(super) fn remote_effect_body(&mut self, p: &play::UpdateMobEffect) {
        let Some(def) = self.remote_effect_def(p.effect) else {
            return;
        };
        let mut e = horizon_client::effects::EffectInstance::from_def(def, p.duration, p.amplifier);
        e.ambient = p.flags & 1 != 0;
        e.visible = p.flags & 2 != 0;
        e.show_icon = p.flags & 4 != 0;
        if self.remote.as_ref().is_none_or(|r| r.entity_id != p.id) {
            if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
                let id = horizon_client::brewing::namespaced(def.id);
                m.load_effect(horizon_client::mobs::StoredEffect::from_instance(id, &e));
                m.extra.ambient_effects.retain(|x| *x != id);
                m.extra.hidden_effects.retain(|x| *x != id);
                if e.ambient {
                    m.extra.ambient_effects.push(id);
                }
                if !e.visible {
                    m.extra.hidden_effects.push(id);
                }
            }
            return;
        }
        let id = def.id;
        let list = &mut self.potions.effects.list;
        match list.iter_mut().find(|x| x.id == id) {
            // forceAddEffect's copyBlendState: an updated effect keeps its fade.
            Some(existing) => {
                e.client_blend = existing.client_blend;
                *existing = e;
            }
            None => {
                // ClientboundUpdateMobEffectPacket.shouldBlend (flag 8).
                let blend = p.flags & 8 != 0;
                if id == "darkness" {
                    self.sculk.darkness = super::super::sculk::darkness_blend_added(&e, blend);
                } else if id == "nausea" {
                    let (o_nausea, nausea) = screen_effects::nausea_blend_added(&e, blend);
                    self.screen_fx.o_nausea = o_nausea;
                    self.screen_fx.nausea = nausea;
                } else if !blend {
                    let has_effect = !e.ends_within(0);
                    e.client_blend = (has_effect, has_effect);
                }
                list.push(e);
            }
        }
    }
    pub(super) fn item_id_body(&self, name: &str) -> i32 {
        let r = self.remote.as_ref().expect("remote");
        r.builtin
            .get("minecraft:item")
            .and_then(|i| i.id(name))
            .unwrap_or(0)
    }
    /// A stack from the server, decoded as the saved and command item NBT
    /// are, so tooltips and models see every field.
    pub(super) fn to_stack_body(&self, s: &Option<Stack>) -> Option<ItemStack> {
        let r = self.remote.as_ref()?;
        let stack = s.as_ref()?;
        if !horizon_protocol::item::custom::permitted(stack, r.registries.custom_components)
            .unwrap_or(false)
        {
            log::warn!("Dropping a stack with unnegotiated custom components");
            return None;
        }
        let decoded = horizon_client::item_sync::from_network(stack, &r.builtin, &r.registries);
        (decoded.count > 0 && &*decoded.item != "minecraft:air").then_some(decoded)
    }
    /// A stack to the server (`SetCreativeModeSlot`): the same component
    /// patch a Horizon server sends its clients, with the registries' ids, so
    /// the server's echo doesn't hand back a bare item.
    pub(super) fn to_network_body(&self, s: &Option<ItemStack>) -> Option<Stack> {
        let r = self.remote.as_ref()?;
        // A stack as the server sent it, only its count changed: its own
        // components go back, as a vanilla client keeps them.
        if let Some((stack, patch)) = s.as_ref().and_then(|s| Some((s, s.wire_patch()?))) {
            let mut out = Stack::new(self.item_id(&stack.item), stack.count as i32);
            let safe = r.registries.custom_components
                || horizon_protocol::item::custom::entries().next().is_none()
                || horizon_protocol::item::WirePatch::decode(&patch)
                    .and_then(|(added, removed)| {
                        let decoded = Stack {
                            added,
                            removed,
                            ..Stack::new(out.item, out.count)
                        };
                        horizon_protocol::item::custom::permitted(&decoded, false)
                    })
                    .unwrap_or(false);
            if safe {
                out.wire = horizon_protocol::item::WirePatch(Some(patch));
                return Some(out);
            }
            log::warn!("Cannot send cached custom components to this peer");
        }
        horizon_client::lan::guest::stack_with_blocks(
            |name| self.item_id(name),
            // Built-in first, as a hub's `SyncData::id` does: potions are one.
            |registry, name| {
                r.builtin
                    .get(registry)
                    .and_then(|ids| ids.id(name))
                    .or_else(|| r.registries.id(registry, name))
                    .or_else(|| {
                        (r.registries.custom_components
                            && registry == "minecraft:data_component_type")
                            .then(|| horizon_protocol::item::custom::id(name))
                            .flatten()
                    })
            },
            s,
            Some(&self.pack.assets.registry),
        )
    }
    /// `HashedStack.create` with the connection's registries (the client's
    /// `decoratedHashOpsGenerator`).
    pub(super) fn hashed_stack_body(&self, s: &Option<ItemStack>) -> Option<Hashed> {
        let r = self.remote.as_ref()?;
        let names = SyncedNames {
            builtin: &r.builtin,
            dynamic: &r.registries,
        };
        self.to_network(s).map(|s| Hashed::create(&s, &names))
    }
}

#[cfg(test)]
mod sent_pose_tests {
    use super::*;

    #[test]
    fn a_sent_pose_reads_what_each_packet_told_the_server() {
        let mut sent = SentPose::default();
        sent.record(
            &S::MovePlayerPosRot(play::MovePlayerPosRot {
                x: 1.0,
                y: 2.0,
                z: 3.0,
                yaw: 4.0,
                pitch: 5.0,
                flags: 1,
            }),
            false,
        );
        sent.record(
            &S::UseItem(play::UseItem {
                hand: 0,
                sequence: 1,
                yaw: 6.0,
                pitch: 7.0,
            }),
            false,
        );
        assert_eq!(
            sent.read(),
            Some(([1.0, 2.0, 3.0], (6.0, 7.0), true, false))
        );
        let answer = S::AcceptTeleportation(play::AcceptTeleportation {
            id: 1,
            x: 8.0,
            y: 9.0,
            z: 10.0,
            yaw: 11.0,
            pitch: 12.0,
        });
        let mut current = sent;
        current.record(&answer, false);
        assert!(current.read().unwrap().2);
        sent.record(&answer, true);
        assert!(!sent.read().unwrap().2);
        sent.sneak = true;
        assert!(sent.replaced().sneak);
        assert_eq!(sent.replaced().read(), None);
    }
}
