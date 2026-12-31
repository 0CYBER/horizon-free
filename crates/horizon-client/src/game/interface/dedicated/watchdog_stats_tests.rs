use super::watchdog_level_line;

/// `ServerLevel.getWatchdogStats`' template with the five commonest
/// types (`getTypeCount`): counts descending, ties by id.
#[test]
fn a_level_stats_line_matches_the_vanilla_template() {
    let line = watchdog_level_line(
        "minecraft:overworld",
        2,
        &[
            ("minecraft:pig".into(), 2),
            ("minecraft:cow".into(), 5),
            ("minecraft:sheep".into(), 5),
            ("minecraft:zombie".into(), 1),
            ("minecraft:chicken".into(), 3),
            ("minecraft:bat".into(), 4),
            ("minecraft:slime".into(), 9),
        ],
        &[("minecraft:chest".into(), 7)],
        3,
        4,
        9,
    );
    // The 2 players join the entity total (29 + 2) as vanilla counts
    // them inside it, but fall below the five commonest types.
    assert_eq!(
        line,
        "minecraft:overworld: players: 2, entities: 31 \
         [minecraft:slime:9,minecraft:cow:5,minecraft:sheep:5,minecraft:bat:4,minecraft:chicken:3], \
         block_entities: 7 [minecraft:chest:7], block_ticks: 3, \
         fluid_ticks: 4, chunk_source: Chunks[S] W: 9 E: 31"
    );
}
