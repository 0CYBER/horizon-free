use super::*;

/// The longest line `ServerboundSignUpdatePacket` carries, in UTF-16 units (`STRING_UTF8` of 384).
const PACKET_LINE: usize = 384;

impl Game<'_> {
    /// The sign editor is closing: the mods may rewrite `lines` or cancel the submit.
    pub(in crate::game) fn native_client_sign_submit(
        &self,
        call: mod_api::__private::ClientSignSubmitCall<'_>,
    ) {
        self.fire_client_sign_submit(call);
    }

    /// What the editor of the sign at `pos` submits for the `typed` lines: the same, what the
    /// mods made of them, or `None` when one cancelled.
    pub(in crate::game) fn submitted_sign_lines(
        &self,
        pos: (i32, i32, i32),
        front: bool,
        typed: [String; 4],
    ) -> Option<[String; 4]> {
        if !mod_api::__private::listened(mod_api::HookId::ClientSignSubmit) {
            return Some(typed);
        }
        let mut lines = typed.to_vec();
        let mut cancel = false;
        self.native_client_sign_submit(mod_api::__private::ClientSignSubmitCall {
            pos: mod_api::BlockPos::new(pos.0, pos.1, pos.2),
            front,
            lines: &mut lines,
            cancel: &mut cancel,
        });
        if cancel {
            return None;
        }
        lines.resize(4, String::new());
        let mut lines = lines.into_iter().map(|line| {
            horizon_client::ui::utf16_prefix(
                &horizon_client::clipboard::strip_formatting(&line),
                PACKET_LINE,
            )
        });
        Some(std::array::from_fn(|_| lines.next().unwrap_or_default()))
    }
}

#[cfg(test)]
pub(in crate::game) mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::containers::BlockEntity;
    use horizon_client::signs::SignData;
    use mod_api::{ClientHost, Flow, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    pub(in crate::game) type Heard = Arc<Mutex<Signs>>;

    /// What the mod does with a submit, and each one it heard.
    #[derive(Default)]
    pub(in crate::game) struct Signs {
        pub(in crate::game) rewrite: Option<Vec<String>>,
        pub(in crate::game) cancel: bool,
        pub(in crate::game) heard: Vec<([i32; 3], bool, Vec<String>)>,
    }

    struct Submits(Heard);
    #[mod_api::__subscriptions]
    impl Hooks for Submits {
        fn client_sign_submit(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::ClientSignSubmitEvent<'_>,
        ) -> Flow {
            let mut signs = self.0.lock().unwrap();
            let pos = [event.pos.x, event.pos.y, event.pos.z];
            signs.heard.push((pos, event.front, event.lines.clone()));
            if let Some(lines) = &signs.rewrite {
                event.lines.clone_from(lines);
            }
            match signs.cancel {
                true => Flow::Cancel,
                false => Flow::Continue,
            }
        }
    }

    pub(in crate::game) fn with_listener(f: impl FnOnce(Heard)) {
        let heard = Heard::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("signs", Box::new(Submits(heard.clone())))].into();
        with_mods(mods, || f(heard.clone()));
    }

    /// In the window's own world the mod hears the typed lines, and its rewrite or cancel
    /// decides what the sign keeps.
    #[test]
    #[ignore = "daily"]
    fn a_mod_rewrites_or_cancels_a_sign_in_its_own_world() {
        with_listener(|heard| {
            with_client_game(|game| {
                let pos = (2, 64, 3);
                let write = |game: &mut crate::game::Game<'_>| {
                    let mut sign = SignData::default();
                    sign.front.lines[1] = "old".into();
                    game.world
                        .block_entities
                        .insert(pos, BlockEntity::Sign(sign));
                    game.open_sign_editor(pos, true);
                    game.sign_input(None, Some("typed"));
                    game.close_sign_editor();
                    let Some(BlockEntity::Sign(sign)) = game.world.block_entities.get(&pos) else {
                        panic!("the sign is gone");
                    };
                    sign.front.lines.clone()
                };
                assert_eq!(write(game), ["typed", "old", "", ""]);
                assert_eq!(
                    heard.lock().unwrap().heard,
                    [(
                        [2, 64, 3],
                        true,
                        vec!["typed".into(), "old".into(), String::new(), String::new()]
                    )]
                );
                heard.lock().unwrap().rewrite = Some(vec!["\u{a7}cmine".into()]);
                assert_eq!(write(game), ["mine", "", "", ""]);
                // The packet counts UTF-16 units, two to each of these.
                heard.lock().unwrap().rewrite = Some(vec!["\u{1f600}".repeat(200)]);
                assert_eq!(write(game)[0], "\u{1f600}".repeat(192));
                heard.lock().unwrap().cancel = true;
                assert_eq!(write(game), ["", "old", "", ""]);
                assert_eq!(heard.lock().unwrap().heard.len(), 4);
            });
        });
    }
}
