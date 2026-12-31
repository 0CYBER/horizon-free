use super::*;
use crate::save::uuid_text;
use crate::scoreboard::{Scoreboard, Team};

/// A board where every other mob is on the player's team, as with a
/// datapack that colours its mobs' names.
fn board(mobs: u32) -> (Scoreboard, HashMap<u32, [i32; 4]>) {
    let mut board = Scoreboard::default();
    board.add_team("red");
    board.add_to_team("Steve", "red");
    let uuids: HashMap<u32, [i32; 4]> = (0..mobs)
        .map(|id| (id, [id as i32, 7, -(id as i32), 11]))
        .collect();
    for (id, uuid) in &uuids {
        if id % 2 == 0 {
            board.add_to_team(&uuid_text(*uuid), "red");
        }
    }
    (board, uuids)
}
/// `Game::mob_teams` as built for each mob before: owned clones of the teams.
fn owned(board: &Scoreboard, uuids: &HashMap<u32, [i32; 4]>) -> HashMap<u32, Team> {
    uuids
        .iter()
        .filter_map(|(id, u)| Some((*id, board.players_team(&uuid_text(*u))?.clone())))
        .collect()
}
fn borrowed<'a>(board: &'a Scoreboard, uuids: &HashMap<u32, [i32; 4]>) -> Teams<'a> {
    Teams {
        player: board.players_team("Steve"),
        mobs: uuids
            .iter()
            .filter_map(|(id, u)| Some((*id, board.players_team(&uuid_text(*u))?)))
            .collect(),
    }
}

#[test]
fn borrowed_teams_answer_as_the_clones() {
    let (board, uuids) = board(40);
    let teams = borrowed(&board, &uuids);
    let old = owned(&board, &uuids);
    for id in 0..41 {
        assert_eq!(teams.of(Who::Mob(id)), old.get(&id), "mob {id}");
    }
    assert_eq!(teams.of(Who::Player).map(|t| t.name.as_str()), Some("red"));
}

/// One tick's worth of team building: once per mob (before) against once.
#[test]
#[ignore]
fn teams_cost() {
    for mobs in [100u32, 250, 500] {
        let (board, uuids) = board(mobs);
        let t = std::time::Instant::now();
        for _ in 0..mobs {
            std::hint::black_box(owned(&board, &uuids));
        }
        let before = t.elapsed();
        let t = std::time::Instant::now();
        let reps = 20;
        for _ in 0..reps {
            std::hint::black_box(borrowed(&board, &uuids));
        }
        let after = t.elapsed() / reps;
        println!(
            "{mobs} mobs, half on a team: per tick {:.3} ms -> {:.3} ms",
            before.as_secs_f64() * 1e3,
            after.as_secs_f64() * 1e3
        );
    }
}
