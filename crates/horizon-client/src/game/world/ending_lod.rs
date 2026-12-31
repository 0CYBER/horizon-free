//! Far terrain on its way out, off the frame.
use std::thread::{Builder, JoinHandle};

/// Ends old far terrain on threads of its own. Its drop joins workers that may be in the middle
/// of generating a chunk, at idle priority: a frame can't wait for that. What needs them gone
/// (the save closing, its files being deleted) calls `Game::release_lod`; dropping this waits too.
#[derive(Default)]
pub(in crate::game) struct EndingLod(Vec<JoinHandle<()>>);

impl EndingLod {
    pub(super) fn end(&mut self, end: impl FnOnce() + Send + 'static) {
        self.0.retain(|thread| !thread.is_finished());
        // Without a thread, `end`'s captures have dropped here, on the caller's.
        if let Ok(thread) = Builder::new().name("Far terrain end".into()).spawn(end) {
            self.0.push(thread);
        }
    }
    pub(super) fn running(&self) -> bool {
        self.0.iter().any(|thread| !thread.is_finished())
    }
    pub(super) fn wait(&mut self) {
        for thread in self.0.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for EndingLod {
    fn drop(&mut self) {
        self.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::EndingLod;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    /// Far terrain whose workers end when told to.
    struct Slow(mpsc::Receiver<()>, Arc<AtomicBool>);
    impl Drop for Slow {
        fn drop(&mut self) {
            let _ = self.0.recv();
            self.1.store(true, Ordering::Release);
        }
    }

    #[test]
    fn only_what_needs_the_far_terrain_gone_waits_for_it() {
        for by_drop in [false, true] {
            let (finish, wait) = mpsc::channel();
            let ended = Arc::new(AtomicBool::new(false));
            let slow = Slow(wait, ended.clone());
            let mut ending = EndingLod::default();
            // Would never return if it waited: nothing has told `slow` to end yet.
            ending.end(move || drop(slow));
            assert!(ending.running());
            assert!(!ended.load(Ordering::Acquire));
            finish.send(()).unwrap();
            if by_drop {
                drop(ending);
            } else {
                ending.wait();
                assert!(!ending.running());
            }
            assert!(ended.load(Ordering::Acquire));
        }
    }

    /// A changed column that unloads while a server's old far terrain ends would reach neither it
    /// nor the next one, which replays only loaded columns.
    #[test]
    #[ignore = "daily"]
    fn another_servers_far_terrain_ends_before_a_column_can_unload() {
        use crate::game::{
            native_client_session::tests::logged_client,
            native_entity_refs::tests::with_client_game,
        };
        use horizon_client::{
            lod::Lod,
            streaming::{LodSampler, LodSource},
        };
        struct Idle;
        impl LodSampler for Idle {
            fn sample(&mut self, _: i32, _: i32) -> Option<horizon_client::lod::Surface> {
                None
            }
        }
        struct Source(Arc<AtomicBool>);
        impl LodSource for Source {
            fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
                Box::new(Idle)
            }
        }
        impl Drop for Source {
            fn drop(&mut self) {
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.0.store(true, Ordering::Release);
            }
        }
        with_client_game(|game| {
            let _pipe = logged_client(game);
            assert!(game.integrated.is_none());
            let ended = Arc::new(AtomicBool::new(false));
            let source = Arc::new(Source(ended.clone()));
            game.lod = Some(Lod::new(source, game.worker_context()));
            game.clear_lod();
            assert!(ended.load(Ordering::Acquire));
            assert!(!game.ending_lod.running());
        });
    }
}
