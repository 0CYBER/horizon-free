use crate::game::{Game, commands::Target};
use horizon_client::{test_instance_block::TestInstanceBlock, text::Text};
use horizon_gameplay::commands::{
    host::{CommandHost, R},
    test_locate::{Pos, TestLocateHost},
};
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::worldgen::structure::Rotation;

impl TestLocateHost for Game<'_> {
    fn select_test_instances(&self, pattern: &str) -> Vec<String> {
        horizon_client::command::args::select_resources(
            self.ui.registries.ids("minecraft:test_instance"),
            pattern,
        )
        .into_iter()
        .cloned()
        .collect()
    }
    fn system_message_if_audible(&mut self, message: Text) {
        if !self.command_source.is_some_and(|s| s.silent) {
            self.system_message(message);
        }
    }
    fn test_source_block(&self) -> Pos {
        Game::test_source_block(self)
    }
    fn current_dim_id(&self) -> String {
        self.dim.id().to_owned()
    }
    fn find_selected_test_positions(
        &mut self,
        center: Pos,
        selected: &[String],
    ) -> Vec<(Pos, String, Rotation)> {
        let mut found = Vec::new();
        for dim in self.loaded_dims() {
            let back = self.enter_command_level(dim);
            for pos in self.find_test_instance_blocks(center, 250) {
                let key = self.test_instance_at(pos).and_then(|b| b.data.test.clone());
                let key = key.map(|k| {
                    if k.contains(':') {
                        k
                    } else {
                        format!("minecraft:{k}")
                    }
                });
                if key.is_some_and(|k| selected.contains(&k)) {
                    found.push((pos, dim.id().to_owned(), self.test_rotation(pos)));
                }
            }
            if let Some(back) = back {
                self.enter_command_level(back);
            }
        }
        found
    }
    fn player_pose(&self) -> Option<([i32; 3], i32, i32)> {
        let player = self.player.as_ref()?;
        let at = [
            player.position.x.floor() as i32,
            player.position.y.floor() as i32,
            player.position.z.floor() as i32,
        ];
        Some((at, self.yaw.floor() as i32, self.pitch.floor() as i32))
    }
    fn pick_source_player_block(&mut self) -> R<Pos> {
        let target = match self.command_source.map(|s| s.entity) {
            Some(Some(Target::Guest(conn))) => self
                .for_player(Target::Guest(conn), |g| g.test_pick_block())
                .ok_or_else(|| self.error("permissions.requires.player", &[]))?,
            _ => {
                self.source_player()?;
                self.test_pick_block()
            }
        };
        Ok((target[0], target[1], target[2]))
    }
    fn find_containing_test_block(&self, target: Pos, radius: i32) -> Option<Pos> {
        self.find_test_instance_blocks(target, radius)
            .into_iter()
            .find(|&p| {
                self.test_structure_box(p).is_some_and(|b| {
                    (0..3).all(|i| {
                        let t = [target.0, target.1, target.2][i];
                        t >= b.min[i] && t <= b.max[i]
                    })
                })
            })
    }
    fn test_structure_origin(&self, block: Pos) -> Option<[i32; 3]> {
        self.test_structure_box(block).map(|b| b.min)
    }
    fn test_name(&self, block: Pos) -> Text {
        Game::test_name(self, block)
    }
    fn highlight_test_pos(&mut self, absolute: [i32; 3], relative: [i32; 3]) {
        if self.lan_acting.is_some() {
            self.guest_packets
                .push(C::GameTestHighlightPos(play::GameTestHighlightPos {
                    absolute,
                    relative,
                }));
        } else {
            Game::highlight_test_pos(self, absolute, relative);
        }
    }
    fn create_test_structure(&mut self, key: &str, size: [i32; 3]) -> Text {
        let at = self.test_position_around();
        self.create_empty_test(key, at, size);
        let padding = self.test_holder_padding(at);
        let low =
            TestInstanceBlock::structure_pos_of([at.0 + padding, at.1 + padding, at.2 + padding]);
        let bedrock = self.pack.assets.registry.default_state("minecraft:bedrock");
        if bedrock.is_some() {
            for x in low[0]..low[0] + size[0] {
                for z in low[2]..low[2] + size[2] {
                    self.set_test_block_state(
                        (x, low[1], z),
                        "minecraft:bedrock",
                        horizon_world::level::flags::UPDATE_ALL,
                    );
                }
            }
        }
        self.test_name(at)
    }
}
