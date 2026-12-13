use super::{Dragon, Phase};
use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_protocol::entity_data::{Value, serializer};

impl Dragon {
    /// `EnderDragon.getAddEntityPacket` synched data that differs from the
    /// defaults (`DATA_SILENT`, `DATA_HEALTH_ID`, `DATA_MOB_FLAGS_ID`, `DATA_PHASE`).
    pub(super) fn lan_meta(&self, silent: bool) -> Vec<(u8, i32, Value)> {
        let mut meta = Vec::new();
        let health = self.health.max(0.0);
        if health != 1.0 {
            meta.push((9, serializer::FLOAT, Value::Float(health)));
        }
        // Mob.DATA_MOB_FLAGS_ID: no AI 1, left-handed 2, aggressive 4.
        let flags =
            i8::from(self.no_ai) | i8::from(self.left_handed) << 1 | i8::from(self.aggressive) << 2;
        if flags != 0 {
            meta.push((15, serializer::BYTE, Value::Byte(flags)));
        }
        let phase = self.phase.id();
        if phase != 10 {
            meta.push((16, serializer::INT, Value::Int(phase)));
        }
        // Entity.DATA_SILENT: each client's copy keeps its flaps and growls quiet.
        if silent {
            meta.push((4, serializer::BOOLEAN, Value::Bool(true)));
        }
        meta
    }

    /// Applies `ClientPacketListener.handleSetEntityData` entries to this dragon.
    pub(super) fn apply_remote_data(&mut self, values: &[(u8, i32, Value)]) {
        for (index, _, value) in values {
            match (index, value) {
                (4, Value::Bool(silent)) => self.silent = *silent,
                (9, Value::Float(health)) => self.health = *health,
                (16, Value::Int(phase)) => self.set_phase(Phase::from_id(*phase)),
                // Mob.DATA_MOB_FLAGS_ID: no AI 1, left-handed 2, aggressive 4.
                (15, Value::Byte(flags)) => {
                    self.no_ai = flags & 1 != 0;
                    self.left_handed = flags & 2 != 0;
                    self.aggressive = flags & 4 != 0;
                }
                _ => {}
            }
        }
    }

    /// `Mob.finalizeSpawn` (EnderDragon keeps it): the follow range's
    /// `random.triangle(0, 0.11485)`, then `setLeftHanded(nextFloat() < 0.05)`,
    /// from the level's random.
    pub(super) fn finalize_spawn_left_handed(random: &mut LegacyRandom) -> bool {
        let _ = random.triangle(0.0, 0.114_850_000_000_000_01);
        random.next_float() < 0.05
    }
}
