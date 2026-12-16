//! A player's attack strength for native server mods, through a `PlayerRef`:
//! `Player.getAttackStrengthScale(partial)`, the charge `Player.attack` reads
//! at its start (`attack_entity` fires before that, and before the swing
//! resets the ticker). Reads return None for a stale handle or a player who
//! isn't online here; a resting guest reads its saved body.
use super::Game;
use super::commands::Target;
use super::native_server::{Acting, PlayerRead};
use horizon_client::attack_strength::{BASE_ATTACK_SPEED, delay};
use mod_api::{AttackRefused, EntityRef, PlayerRef};

impl Game<'_> {
    /// `Player.getAttackStrengthScale(partial)` for `player`.
    /// Returns `None` for a non-finite partial tick; finite partials are not restricted.
    pub(in crate::game) fn player_attack_strength_scale(
        &self,
        player: PlayerRef,
        partial: f32,
    ) -> Option<f32> {
        if !partial.is_finite() {
            return None;
        }
        let read = self.player_handle_read(player)?;
        // 1.8.9 had no attack cooldown.
        if self.legacy_rules() {
            return Some(1.0);
        }
        Some(match read {
            PlayerRead::Acting { .. } => return self.attack_strength_scale_at(partial),
            PlayerRead::Guest(guest) => {
                let (ticks, item, item_broken) = self
                    .lan
                    .as_ref()?
                    .play
                    .get(&guest.conn)
                    .map_or((0, None, false), |play| {
                        (
                            play.attack_ticks(),
                            play.attack_item(),
                            play.attack_item_broken(),
                        )
                    });
                let speed = guest_attack_speed(self, guest, item, item_broken);
                ((ticks as f32 + partial) / delay(speed)).clamp(0.0, 1.0)
            }
        })
    }

    /// `LivingEntity.attackStrengthTicker` for `player` (not synced to clients).
    pub(in crate::game) fn player_attack_strength_ticker(&self, player: PlayerRef) -> Option<i32> {
        if !self.is_logical_server() {
            return None;
        }
        match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => Some(self.attack_ticks),
            PlayerRead::Guest(guest) => Some(
                self.lan
                    .as_ref()?
                    .play
                    .get(&guest.conn)
                    .map_or(0, |play| play.attack_ticks()),
            ),
        }
    }

    /// Sets `LivingEntity.attackStrengthTicker` for `player` (not synced to clients).
    pub(in crate::game) fn player_set_attack_strength_ticker(
        &mut self,
        player: PlayerRef,
        ticks: i32,
    ) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        let Some(read) = self.player_handle_read(player) else {
            return false;
        };
        match read {
            PlayerRead::Acting { .. } => {
                self.attack_ticks = ticks;
                if self.lan_acting.is_none() {
                    self.hand_strength.ticker = ticks;
                }
                true
            }
            PlayerRead::Guest(guest) => {
                let conn = guest.conn;
                let Some(host) = self.lan.as_mut() else {
                    return false;
                };
                host.play.entry(conn).or_default().set_attack_ticks(ticks);
                true
            }
        }
    }

    /// `Player.attack(target)` for a connected, fake, or single-player acting player.
    /// Skips packet-only checks (spectator, reach, border, kick list) and arm swings.
    pub(in crate::game) fn player_attack(
        &mut self,
        player: PlayerRef,
        target: EntityRef,
    ) -> Result<bool, AttackRefused> {
        if !self.is_logical_server() {
            return Err(AttackRefused::Stale);
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return Err(AttackRefused::Stale);
        };
        if player.entity().epoch() != epoch || target.epoch() != epoch {
            return Err(AttackRefused::Stale);
        }
        if !self.lan_guest_swaps.is_empty()
            || !self.transactions.is_empty()
            || self.fake_action.acting()
            || self.held_out.contains(&target.id())
        {
            return Err(AttackRefused::Busy);
        }

        // Resolve the attacking player: guest (real or fake) or single-player acting owner.
        enum Attacker {
            Guest(usize, u32),
            Acting,
        }
        let attacker = if let Some(host) = self.lan.as_ref()
            && let Some(gi) = host
                .hub
                .guests
                .identity_index(player.uuid(), player.entity().id())
            && let Some(guest) = host.hub.guests.get(gi)
            && guest.placed
        {
            if guest.dimension != self.dim.id() {
                return Err(AttackRefused::OtherLevel);
            }
            Attacker::Guest(gi, guest.conn)
        } else if matches!(
            self.player_handle_read(player),
            Some(PlayerRead::Acting { .. })
        ) {
            Attacker::Acting
        } else {
            return Err(AttackRefused::Stale);
        };

        if target.id() == player.entity().id() {
            return Err(AttackRefused::Unsupported);
        }
        let target_id = i32::try_from(target.id()).map_err(|_| AttackRefused::Stale)?;
        self.attack_target(target)?;

        let _acting = Acting::start_unswung(&self.fake_action);
        match attacker {
            Attacker::Guest(gi, conn) => self.guest_player_attack(conn, gi, target_id, false),
            Attacker::Acting => self.acting_player_attack(target_id),
        }
    }

    pub(super) fn attack_target(&self, entity: EntityRef) -> Result<Target, AttackRefused> {
        use horizon_client::join_seq::residency::table::EntityLookup;
        let EntityLookup::Found { location, value } = self.server_resident_entity(entity.id())
        else {
            return Err(AttackRefused::Stale);
        };
        if location.owner.dimension != self.dim.key() {
            return Err(AttackRefused::OtherLevel);
        }
        Ok(value)
    }

    /// `Player.attack(target)` for the single-player acting player (no guest record).
    fn acting_player_attack(&mut self, id: i32) -> Result<bool, AttackRefused> {
        let target_entity = self
            .level_entity(id)
            .filter(|t| !matches!(t, Target::Knot(_)))
            .map(|t| {
                let primed_tnt = match t {
                    Target::Tnt(id) => Some(id),
                    _ => None,
                };
                (
                    t,
                    self.target_type(t),
                    self.target_position(t).unwrap_or_default(),
                    primed_tnt,
                )
            });
        if let Some((target, kind, at, primed_tnt)) = target_entity {
            let mut canceled = false;
            let dimension = self.dim.id();
            self.native_attack_entity(dimension, id, &kind, at, &mut canceled);
            if canceled || self.native_left_click_entity_event(id, &kind) {
                return Ok(false);
            }
            if !self.entity_is_attackable(target) {
                return Ok(false);
            }
            if let Some(tnt) = primed_tnt {
                self.attack_primed_tnt(tnt);
                return Ok(true);
            }
        }
        if let Ok(uid) = u32::try_from(id)
            && self
                .others
                .iter()
                .any(|o| o.id == uid && o.interaction.is_some())
        {
            return Ok(false);
        }
        if let Some(i) = self
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id != 0 && p.id as i32 == id && self.attackable_projectile(p))
        {
            if matches!(
                self.creatures.projectiles[i].kind,
                horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. }
            ) {
                self.hit_shulker_bullet(i);
            } else {
                self.deflect(i);
            }
            return Ok(true);
        }
        if let Some(index) = self
            .mobs
            .iter()
            .position(|m| m.id as i32 == id && !m.removed && m.alive())
            .filter(|_| self.dragon.as_ref().is_none_or(|d| d.id as i32 != id))
        {
            if self.riding == Some(self.mobs[index].id) {
                return Ok(false);
            }
            self.attack_mob(index);
            return Ok(true);
        }
        if let Some(index) = self.boats.iter().position(|boat| boat.id as i32 == id) {
            self.strike_boat(index);
            return Ok(true);
        }
        self.strike_named_special(id as u32)
    }

    pub(super) fn strike_named_special(&mut self, id: u32) -> Result<bool, AttackRefused> {
        if let Some(i) = self.paintings.iter().position(|p| p.id == id) {
            return Ok(self.strike_painting(i));
        }
        if let Some(i) = self.item_frames.iter().position(|p| p.id == id) {
            return Ok(self.strike_frame(i));
        }
        if let Some(i) = self.armor_stands.iter().position(|p| p.id == id) {
            return Ok(self.strike_armor_stand(i));
        }
        if let Some(i) = self.cushions.iter().position(|p| p.id == id) {
            return Ok(self.strike_cushion(i));
        }
        if let Some(i) = self.carts.iter().position(|p| p.id == id) {
            return Ok(self.strike_cart(i));
        }
        if let Some(i) = self.crystals.iter().position(|p| p.id == id) {
            return Ok(self.strike_dragon(super::dragon::CRYSTAL_IDS + i as u32));
        }
        if let Some(d) = self.dragon.as_ref().filter(|d| d.alive() && d.id != 0)
            && (d.id + 1..=d.id + 8).contains(&id)
        {
            return Ok(self.strike_dragon(super::dragon::SPECIAL + (id - d.id - 1)));
        }
        Err(AttackRefused::Unsupported)
    }
}

/// `Game.main_hand_attack_speed` for a guest between turns: its saved body's
/// attack speed base, the main-hand item of its last tick, and its effects'
/// modifiers.
fn guest_attack_speed(
    game: &Game<'_>,
    guest: &horizon_client::lan::guest::Guest,
    item: Option<&str>,
    item_broken: bool,
) -> f64 {
    let base = guest
        .motion
        .as_ref()
        .and_then(|player| {
            let key = player.attributes.key("minecraft:attack_speed")?;
            let handle = player.attributes.lookup(Some(&key))?;
            player
                .attributes
                .instance(&handle)
                .ok()
                .map(|value| value.base_value())
        })
        .unwrap_or(BASE_ATTACK_SPEED);
    // `collectEquipmentChanges`: a broken stack's modifiers never apply, so
    // its attack speed is not added either. Gate on the last-tick stack's
    // broken-ness, not the currently selected one: `SetCarriedItem` updates
    // the selection at once, but the attributes keep the last tick's item
    // until the next tick's equipment update.
    let value = base
        + if item_broken {
            0.0
        } else {
            item.and_then(|id| game.items().get(id))
                .map_or(0.0, |info| f64::from(info.attack_speed))
        };
    game.sanitize_attack_speed(
        guest
            .effects
            .modifiers()
            .into_iter()
            .filter(|modifier| modifier.0 == "minecraft:attack_speed")
            .fold(value, |value, modifier| value * (1.0 + modifier.2)),
    )
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::items::ItemStack;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use mod_api::{AttackRefused, EntityRef, WorldEpoch};

    /// Setting the attack strength ticker via `PlayerRef::set_attack_strength_ticker` reads back
    /// identically, updates `attack_strength_scale`, and `PlayerRef::attack` deals vanilla melee
    /// damage without swinging and resets the ticker to 0; self, stale, non-attackable, and busy
    /// calls refuse or stop as specified.
    #[test]
    #[ignore = "daily"]
    fn player_attack_and_ticker_set_read_scale_and_reset() {
        with_game(|game| {
            game.player =
                Some(horizon_client::motion::PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.lan_acting_uuid = Some(123);
            game.lan_acting_entity = Some(0);
            let acting_id = game.native_acting_id();
            let player = game.player(acting_id).expect("acting player");

            // Set and read back the integer ticker; scale follows immediately.
            assert!(player.set_attack_strength_ticker(game, 2));
            assert_eq!(player.attack_strength_ticker(game), Some(2));
            let expected_scale = ((2.0_f32 + 0.5) / delay(BASE_ATTACK_SPEED)).clamp(0.0, 1.0);
            assert_eq!(
                player.attack_strength_scale(game, 0.5),
                Some(expected_scale)
            );

            assert!(player.set_attack_strength_ticker(game, -3));
            assert_eq!(player.attack_strength_ticker(game), Some(-3));
            assert_eq!(player.attack_strength_scale(game, 0.5), Some(0.0));

            assert!(player.set_attack_strength_ticker(game, 100));
            assert_eq!(player.attack_strength_ticker(game), Some(100));
            assert_eq!(player.attack_strength_scale(game, 0.5), Some(1.0));

            // Spawn a pig and attack it with an empty hand (1.0 base damage, full charge).
            let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs
                .push(Mob::new(50, pig_kind, Vec3::new(3.5, 65.0, 3.5), 0.0));
            let target = game.entity(50).expect("pig entity ref");
            let before_hp = game.mobs[0].health;
            let swings_before = game.swings_started;

            assert_eq!(player.attack(game, target), Ok(true));
            assert_eq!(game.mobs[0].health, before_hp - 1.0);
            assert_eq!(player.attack_strength_ticker(game), Some(0));
            assert_eq!(game.swings_started, swings_before, "attack must not swing");

            // Refusals: self target -> Unsupported, stale target -> Stale, non-attackable -> Ok(false).
            assert_eq!(
                player.attack(game, player.entity()),
                Err(AttackRefused::Unsupported)
            );
            let stale_target = EntityRef::new(WorldEpoch::new(target.epoch().get() + 1), 50);
            assert_eq!(player.attack(game, stale_target), Err(AttackRefused::Stale));

            // Spawn a dropped item: `ItemEntity.isAttackable` is false -> Ok(false).
            let (item_id, _) = game
                .spawn_item_own(ItemStack::new("minecraft:stone", 1), [3.5, 65.0, 3.5], 0)
                .expect("spawned item");
            let item_ref = game.entity(item_id).expect("item entity ref");
            assert_eq!(player.attack(game, item_ref), Ok(false));

            // Busy refusal while another action/attack guard is active.
            {
                let _guard = Acting::start_unswung(&game.fake_action);
                assert_eq!(player.attack(game, target), Err(AttackRefused::Busy));
            }
        });
    }
}
