use super::*;
use horizon_client::join_seq::{JoinList, JoinSeq, Joined as _};

#[test]
fn first_join_uses_join_sequence_when_storage_is_reordered() {
    struct E {
        join: JoinSeq,
    }
    impl horizon_client::join_seq::Joined for E {
        fn join_seq(&self) -> JoinSeq {
            self.join
        }
        fn set_join_seq(&mut self, join: JoinSeq) {
            self.join = join;
        }
    }
    let mut list: JoinList<E> = JoinList::default();
    for _ in 0..3 {
        list.push(E {
            join: JoinSeq::UNJOINED,
        });
    }
    let first = list[0].join_seq();
    list.swap(0, 2);
    assert_eq!(list.min_join(), Some(first));
}

#[test]
fn suffix_min_propagates_later_batch_joins_backward() {
    let a = JoinSeq::next();
    let b = JoinSeq::next();
    let c = JoinSeq::next();
    let mut firsts = [None; Batch::COUNT];
    firsts[Batch::ArmorStands as usize] = Some(c);
    firsts[Batch::Mobs as usize] = Some(a);
    firsts[Batch::General as usize] = Some(b);
    let suffix = compute_suffix_min(firsts);
    assert_eq!(suffix[Batch::ArmorStands as usize], a);
    assert_eq!(suffix[Batch::Boats as usize], a);
    assert_eq!(suffix[Batch::Mobs as usize], a);
    assert_eq!(suffix[Batch::Projectiles as usize], b);
    assert_eq!(suffix[Batch::General as usize], b);
}

#[test]
fn woken_idle_entities_restart_in_idle_order() {
    let first = JoinSeq::next();
    let second = JoinSeq::next();
    let mut restarts = TickRestarts::default();
    restarts.went_idle(first);
    restarts.went_idle(second);
    restarts.restart_woken(|_| Some(Vec3::new(0.5, 64.0, 0.5)), |_, _| true);
    assert!(restarts.idle.is_empty());
    assert!(restarts.restarted[&first] < restarts.restarted[&second]);
}
