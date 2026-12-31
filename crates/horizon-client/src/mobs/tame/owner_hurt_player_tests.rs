use super::*;
use crate::mobs::player_selection::{PlayerSelection, TickPlayer};
use crate::mobs::world::{test_player, with_test_world};
use std::sync::Arc;

const OWNER: [i32; 4] = [1, 0, 0, 0];
const VICTIM: [i32; 4] = [2, 0, 0, 0];
const BYSTANDER: [i32; 4] = [3, 0, 0, 0];

fn view(uuid: [i32; 4], x: f64, team: Option<(&str, bool)>) -> PlayerView {
    let mut p = test_player(Vec3::new(x, 64.0, 0.5));
    p.uuid = uuid;
    p.team = team.map(|(name, fire)| (Arc::from(name), fire));
    p
}

/// The player branch itself, over views alone: `pvp` off, peaceful, an
/// ally (friendly fire or not — DEFAULT targeting refuses allies
/// before `canHarmPlayer` is asked), an unseen, creative, spectator or
/// dead victim, and the owner themself are all refused; anyone else
/// the owner may harm is accepted.
#[test]
fn only_a_player_the_owner_may_harm_is_accepted() {
    let owner = view(OWNER, 0.0, Some(("red", false)));
    let victim = view(VICTIM, 1.0, None);
    let accepted = |owner: &PlayerView, victim: Option<&PlayerView>, uuid, pvp| {
        player_victim_accepted(owner, victim, uuid, pvp, 2)
    };
    assert!(accepted(&owner, Some(&victim), VICTIM, true));
    assert!(!accepted(&owner, Some(&victim), VICTIM, false), "pvp off");
    assert!(
        !player_victim_accepted(&owner, Some(&victim), VICTIM, true, 0),
        "peaceful"
    );
    assert!(!accepted(&owner, None, VICTIM, true), "victim not seen");
    assert!(!accepted(&owner, Some(&owner), OWNER, true), "the owner");
    let ally = view(VICTIM, 1.0, Some(("red", false)));
    assert!(
        !accepted(&owner, Some(&ally), VICTIM, true),
        "ally, no fire"
    );
    let ally_fire = view(VICTIM, 1.0, Some(("red", true)));
    let owner_fire = view(OWNER, 0.0, Some(("red", true)));
    assert!(
        !accepted(&owner_fire, Some(&ally_fire), VICTIM, true),
        "ally, fire: DEFAULT targeting still refuses allies"
    );
    let foe = view(VICTIM, 1.0, Some(("blue", false)));
    assert!(accepted(&owner, Some(&foe), VICTIM, true), "other team");
    let mut creative = victim.clone();
    creative.creative = true;
    assert!(!accepted(&owner, Some(&creative), VICTIM, true), "creative");
    let mut spectator = victim.clone();
    spectator.spectator = true;
    assert!(
        !accepted(&owner, Some(&spectator), VICTIM, true),
        "spectator"
    );
    let mut dead = victim.clone();
    dead.alive = false;
    assert!(!accepted(&owner, Some(&dead), VICTIM, true), "dead");
}

/// Starting on a player victim switches the tick's selected player to
/// that victim, so the pet's attacks reach them, not the owner or a
/// nearer bystander.
#[test]
fn starting_on_a_player_victim_selects_them() {
    let selection = PlayerSelection::new(
        vec![
            TickPlayer {
                entity_id: 10,
                connection: None,
                view: view(OWNER, 0.0, None),
            },
            TickPlayer {
                entity_id: 11,
                connection: Some(7),
                view: view(VICTIM, 1.0, None),
            },
            TickPlayer {
                entity_id: 12,
                connection: Some(8),
                view: view(BYSTANDER, 0.5, None),
            },
        ],
        Some(12),
    )
    .unwrap();
    select_hurt_player(Some(&selection), VICTIM);
    assert_eq!(selection.selected().unwrap().view.uuid, VICTIM);
    assert!(selection.has_switched());
}

/// `OwnerHurtByTargetGoal`/`OwnerHurtTargetGoal` against a player victim
/// the owner's record names by UUID: the pet takes that player only
/// while the `pvp` rule is on, the difficulty is not peaceful, and the
/// victim is not the owner's teammate (friendly fire or not), finds
/// its owner by UUID even when a bystander is the selected player,
/// switches the tick's selection to the victim, and never takes the
/// owner or an invalid (creative, dead) victim. Mob victims are
/// covered by `tests::a_pet_does_not_avenge_its_owner_on_a_dead_attacker`.
#[test]
#[ignore = "daily"]
fn a_pet_targets_the_player_its_owner_hurt_only_when_pvp_and_teams_allow() {
    // (record is hurt_by, pvp, owner team, victim team, victim named,
    // victim creative, victim alive, bystander selected, peaceful,
    // pet targets)
    let cases: &[(
        bool,
        bool,
        Option<(&str, bool)>,
        Option<(&str, bool)>,
        [i32; 4],
        bool,
        bool,
        bool,
        bool,
        bool,
    )] = &[
        (
            true, true, None, None, VICTIM, false, true, false, false, true,
        ),
        (
            true, false, None, None, VICTIM, false, true, false, false, false,
        ),
        (
            true, true, None, None, VICTIM, false, true, false, true, false,
        ),
        (
            true,
            true,
            Some(("red", false)),
            Some(("red", false)),
            VICTIM,
            false,
            true,
            false,
            false,
            false,
        ),
        (
            true,
            true,
            Some(("red", true)),
            Some(("red", true)),
            VICTIM,
            false,
            true,
            false,
            false,
            false,
        ),
        (
            true,
            true,
            Some(("red", false)),
            Some(("blue", false)),
            VICTIM,
            false,
            true,
            false,
            false,
            true,
        ),
        (
            false, true, None, None, VICTIM, false, true, true, false, true,
        ),
        (
            true, true, None, None, VICTIM, true, true, false, false, false,
        ),
        (
            true, true, None, None, VICTIM, false, false, false, false, false,
        ),
        (
            true, true, None, None, OWNER, false, true, false, false, false,
        ),
    ];
    let mut outcomes = Vec::new();
    if !with_test_world(&[], |w, types| {
        for &(hurt_by, pvp, owner_team, victim_team, named, creative, alive, hide, peaceful, _) in
            cases
        {
            let mut owner = view(OWNER, 1.5, owner_team);
            let record = Some((HurtWho::Player(named), 5));
            if hurt_by {
                owner.hurt_by = record;
            } else {
                owner.last_hurt = record;
            }
            let mut victim = view(VICTIM, 2.5, victim_team);
            victim.creative = creative;
            victim.alive = alive;
            let bystander = view(BYSTANDER, 0.5, None);
            let selection = PlayerSelection::new(
                vec![
                    TickPlayer {
                        entity_id: 10,
                        connection: None,
                        view: owner,
                    },
                    TickPlayer {
                        entity_id: 11,
                        connection: Some(7),
                        view: victim,
                    },
                    TickPlayer {
                        entity_id: 12,
                        connection: Some(8),
                        view: bystander,
                    },
                ],
                Some(if hide { 12 } else { 10 }),
            )
            .unwrap();
            let mut world = w.clone();
            world.player_selection = Some(&selection);
            world.pvp = pvp;
            if peaceful {
                world.difficulty = crate::mobs::spawning::LocalDifficulty::new(0, 18000, 0, 0.0);
            }
            let kind = Arc::new(types.types["minecraft:wolf"].clone());
            let mut wolf = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            wolf.extra.tame = true;
            wolf.extra.owner = Some(OWNER);
            if hurt_by {
                wolf.ai.targets.add(1, OwnerHurtBy::default());
            } else {
                wolf.ai.targets.add(1, OwnerHurt::default());
            }
            let mut lr = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: &world,
                level: &mut lr.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut wolf.ai.targets);
            goals.tick(&mut wolf, &mut cx);
            let running = goals.is_running(if hurt_by { "OwnerHurtBy" } else { "OwnerHurt" });
            outcomes.push((
                running,
                wolf.ai.target,
                selection.selected().map(|p| p.view.uuid),
            ));
            wolf.ai.targets = goals;
        }
    }) {
        return;
    }
    let expected: Vec<(bool, Option<Who>, Option<[i32; 4]>)> = cases
        .iter()
        .map(|&(_, _, _, _, _, _, _, hide, _, targets)| {
            (
                targets,
                targets.then_some(Who::Player),
                // Starting switches the selection to the victim; a
                // refused case leaves the initial selection in place.
                Some(if targets {
                    VICTIM
                } else if hide {
                    BYSTANDER
                } else {
                    OWNER
                }),
            )
        })
        .collect();
    assert_eq!(
        outcomes,
        expected,
        "hurt_by/last_hurt = {:?} rows: pvp, peaceful and team rules gate the player \
         victim, the owner is found by UUID behind a bystander, the selection switches \
         to the victim, and the owner is never the target",
        cases.iter().map(|c| c.0).collect::<Vec<_>>()
    );
}
