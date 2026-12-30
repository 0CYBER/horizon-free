//! The game with a native mod that adds levels, for `tools/mod_dimensions_e2e.py`. It is what the
//! launcher's generated `main` builds, with one mod: `dimprobe` registers the level
//! `dimprobe:pocket` on the game's noise, the chunk generator `dimprobe:slab`, and the level
//! `dimprobe:slabs` it fills. The server command `dimprobe enter <level>` sends its player there
//! with `run_command`, inside the command, and `dimprobe later <level>` from the next server tick,
//! where no player's state is swapped in. `dimprobe marker` spawns a declared entity above the
//! slab floor for the command and save checks. The run needs a `horizon-native-mods/dimprobe` package
//! beside the executable, which the harness writes.
//!
//! `tests/left_out_world.rs` builds other mods into it with [`LIBRARY_MODS`].
//!
//! A crate and not an example of horizon-client: an example builds with the dev-dependencies, whose
//! `testing` feature keeps the mods per thread, and the server thread would see none.
mod orchard;
use mod_api::__private::native::BuiltMod;
use mod_api::Side;
use mod_api::{
    BlockKey, ChunkAccess, ChunkGenerator, CommandArgumentValue, CommandSource, DimensionSettings,
    Flow, Hooks, LoopSide, ModEntry, RegisterCommandsEvent, Registrar, RegistrationContext,
    RunModCommandEvent, ServerHost, ServerTickEvent, ServerTickPhase, StructureCandidate,
    StructureCandidateSelector, StructureCell, StructureSpreadType, Text, VanillaStages,
};
use std::sync::Mutex;

const BUILT: &[BuiltMod] = &[BuiltMod {
    id: "dimprobe",
    version: "1.0.0",
    side: Side::Both,
}];

/// Builds these in instead of `dimprobe`: `left_out_addon` alone, or with `left_out_lib`, the library
/// its manifest needs, for any other value than `without`; and `left_out_off`, which the test switches off.
/// Their packages hold everything they add.
const LIBRARY_MODS: &str = "HORIZON_TEST_LIBRARY_MODS";
const WITH_LIBRARY: &[BuiltMod] = &[
    BuiltMod {
        id: "left_out_lib",
        version: "1.0.0",
        side: Side::Both,
    },
    WITHOUT_LIBRARY[0],
    WITHOUT_LIBRARY[1],
];
const WITHOUT_LIBRARY: &[BuiltMod] = &[
    BuiltMod {
        id: "left_out_addon",
        version: "1.0.0",
        side: Side::Both,
    },
    BuiltMod {
        id: "left_out_off",
        version: "1.0.0",
        side: Side::Both,
    },
];

/// A mod whose code does nothing.
struct Quiet;

#[mod_api::__subscriptions]
impl Hooks for Quiet {}

/// A stone floor up to y=0 under a gold block at each chunk's corner, its y the world's seed
/// modulo 16 above the floor: terrain only this generator makes.
struct Slab {
    stone: BlockKey,
    gold: BlockKey,
    structures: bool,
}

impl ChunkGenerator for Slab {
    fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
        let stone = chunk.state(self.stone);
        let gold = chunk.state(self.gold);
        let [x, z] = [chunk.pos().x * 16, chunk.pos().z * 16];
        for (dx, dz) in (0..16).flat_map(|dx| (0..16).map(move |dz| (dx, dz))) {
            for y in chunk.min_y()..=0 {
                chunk.set_block([x + dx, y, z + dz], stone);
            }
        }
        let marker = 1 + chunk.seed().rem_euclid(16) as i32;
        chunk.set_block([x, marker, z], gold);
    }

    fn vanilla_stages(&self) -> VanillaStages {
        VanillaStages {
            structures: self.structures,
            ..Default::default()
        }
    }
}

struct PaintedCandidates;

impl StructureCandidateSelector for PaintedCandidates {
    fn candidate(&self, cell: &StructureCell<'_>) -> StructureCandidate {
        use mod_api::ChunkPos;
        if cell.side != LoopSide::Server
            || cell.level != "test:painted"
            || cell.generator != "dimprobe:painted"
            || cell.structure_set != "test:primary_set"
            || cell.seed != 42
            || (cell.spacing, cell.separation, cell.spread, cell.salt)
                != (12, 2, StructureSpreadType::Triangular, 103)
        {
            return StructureCandidate::Skip;
        }
        match cell.cell {
            [0, 0] => StructureCandidate::Chunk(ChunkPos::new(1, 2)),
            [1, 0] => StructureCandidate::Skip,
            // One is outside the negative cell; the other is in the separation margin.
            [-1, 0] => StructureCandidate::Chunk(ChunkPos::new(0, 6)),
            [-2, 0] => StructureCandidate::Chunk(ChunkPos::new(-13, 4)),
            _ => StructureCandidate::Vanilla,
        }
    }
}

#[derive(Default)]
struct DimProbe {
    /// The line the next server tick runs.
    later: Mutex<Option<String>>,
}

/// The command that sends `name` to `level`, 40 blocks over the world's y=0.
fn travel(level: &str, name: &str) -> String {
    format!("execute in dimprobe:{level} run tp {name} 8 40 8")
}

#[mod_api::__subscriptions]
impl Hooks for DimProbe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let gold = r.block_key("minecraft:gold_block");
        r.register_chunk_generator(
            "slab",
            Slab {
                stone,
                gold,
                structures: false,
            },
        );
        r.register_chunk_generator(
            "painted",
            Slab {
                stone,
                gold,
                structures: true,
            },
        );
        r.register_structure_candidate_selector("painted", PaintedCandidates);
        r.register_pool_element_type("fruit", orchard::Fruit);
        r.register_structure_type("orchard", orchard::Site::Orchard);
        r.register_structure_type("lookout", orchard::Site::Lookout);
        r.declare_general_entity(
            "marker",
            mod_api::GeneralEntityCategory::Misc,
            0.5,
            1.0,
            mod_api::GeneralSavePolicy::Save,
            true,
            8,
            3,
            1,
            &[],
        )
        .expect("register dimprobe:marker");
        r.register_dimension(
            "pocket",
            DimensionSettings {
                min_y: -128,
                height: 448,
                logical_height: 448,
                ..Default::default()
            },
        );
        r.register_dimension(
            "slabs",
            DimensionSettings {
                min_y: -32,
                height: 128,
                logical_height: 128,
                generator: "dimprobe:slab".into(),
                biome: "minecraft:desert".into(),
                ..Default::default()
            },
        );
    }

    fn register_commands(&self, _: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event.commands.extend([
            mod_api::Command::new("dimprobe enter <level:word>"),
            mod_api::Command::new("dimprobe later <level:word>"),
            mod_api::Command::new("dimprobe marker"),
        ]);
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        let CommandSource::Player { player, .. } = event.source else {
            return Flow::Continue;
        };
        if event.command.literals.iter().any(|word| word == "marker") {
            let spawned = player.level(&*host).is_some_and(|level| {
                level
                    .spawn_entity(
                        host,
                        "dimprobe:marker",
                        [8.5, 2.0, 8.5],
                        &mod_api::EntitySpawn::new(mod_api::SpawnBody::General),
                    )
                    .is_some()
            });
            host.commands()
                .feedback(Text::literal(format!("dimprobe spawned={spawned}")))
                .expect("bounded probe text");
            return Flow::Cancel;
        }
        let Some(CommandArgumentValue::String(level)) = event.command.argument("level") else {
            return Flow::Continue;
        };
        let Some(name) = player.name(&*host) else {
            return Flow::Continue;
        };
        let line = travel(level, &name);
        if event.command.literals.iter().any(|word| word == "later") {
            *self.later.lock().unwrap() = Some(line);
            host.commands()
                .feedback(Text::literal("dimprobe queued"))
                .expect("bounded probe text");
        } else {
            let ran = host.commands().run_command(&line);
            host.commands()
                .feedback(Text::literal(format!("dimprobe ran={ran}")))
                .expect("bounded probe text");
        }
        Flow::Cancel
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickStart { .. })
            && let Some(line) = self.later.lock().unwrap().take()
        {
            let ran = host.commands().run_command(&line);
            log::info!("dimprobe later ran={ran}");
        }
    }
}

fn main() {
    horizon_mod_host::exit_if_compile_child();
    let startup = horizon_client::entry::prepare();
    let built = match std::env::var(LIBRARY_MODS) {
        Err(_) => BUILT,
        Ok(with) if with == "without" => WITHOUT_LIBRARY,
        Ok(_) => WITH_LIBRARY,
    };
    let mods = built
        .iter()
        .map(|built| match built.id {
            "dimprobe" => ModEntry::new(built.id, Box::<DimProbe>::default()),
            id => ModEntry::new(id, Box::new(Quiet)),
        })
        .collect();
    horizon_mod_host::main_with(mods, &[], built, startup);
}
