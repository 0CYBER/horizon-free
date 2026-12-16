# Preparing without Java

`horizon-prepare` normally runs Mojang's exporters and data generator on a JVM to compute a
version's tables (facts, models, collision, world generator data, command registries...). A
phone has no JDK, and on a PC that means finding or downloading Java just to prepare. Since the
tables are the same for every player of a version, they can be computed once and published, then
combined locally with each player's own game files (#1750, the "prepare-without-java" roadmap
item).

## The two commands

Once per version, on a machine with Java (CI):

```sh
horizon-prepare --prepare --complete
horizon-prepare pack-facts --resources .local/horizon-client/26.3 --out horizon-facts-26.3.zip
```

On each player's machine, no Java:

```sh
horizon-prepare assemble \
    --facts horizon-facts-26.3.zip \
    --client-jar ~/.minecraft/versions/26.3/26.3.jar \
    --asset-index ~/.minecraft/assets/indexes/26.json \
    --output .local/horizon-client/26.3
horizon-prepare --check --output .local/horizon-client/26.3
```

`--assets-dir` is only needed when the asset index is not in `<assets>/indexes/`: the store is
the `assets` folder above it. The optional `sounds` step (about 380 MB) still runs separately,
without Java: `horizon-prepare sounds`.

Publish the archive with its SHA-256 (`shasum -a 256 horizon-facts-26.3.zip`); a launcher
should check it before assembling. Assemble into a staging folder and swap it in: a failure
keeps the old resources.

## What travels

`pack-facts` sorts every file of a preparation into one of three kinds
(`crates/horizon-prepare/src/facts.rs`):

- **Tables** (packed): what the exporters, the data generator and the Rust table steps compute:
  `facts.json`, `cached-collision.nbt`, `model-states.json`, `entity-types.json`, and the rest,
  under the preparation's root and in `worldgen/blocks/`, `worldgen/biome_parameters/` and
  `biome-parameters/`.
- **Player files** (not packed): the client jar's assets and data, `pack.png`, the asset index,
  `block-tags.json`, `damage-tags.json` and `damage-types.json` (the registry text preparation
  exports), and the world generator's registry bundles and structure templates. `assemble`
  recreates them from the player's client jar and asset index.
- **Run-time files** (neither): the manifest (carried in the index instead), the stamp, the lock,
  `horizon-data.bin`, `horizon-sprites.cache` and logs.

A file it does not know fails both commands, so a new preparation output must be classified
there.

The archive holds `horizon-facts.json` first, then each table at its path from the resources
root. The index names the Minecraft version, the `OUTPUT_VERSION` that made the tables, the
preparation's `horizon-resources.json` and each table's SHA-256. A facts archive is only read by
a preparer with the same `OUTPUT_VERSION` and resources layout (`SCHEMA`), and only the pinned
client jar is assembled (its SHA-256 is in the manifest).

## What it means legally

The archive holds computed tables only: no Mojang code, no assets, no game jars, and no files
copied out of them. Whether these tables may be published at all is the maintainer's decision
(the issue's open question), so this change adds the commands but publishes nothing.

## From Rust

```rust
let sources = horizon_prepare::facts::Sources {
    facts: Path::new("horizon-facts-26.3.zip"),
    client_jar: Path::new("26.3.jar"),
    asset_index: Path::new("assets/indexes/26.json"),
    assets_dir: None,
};
horizon_prepare::facts::assemble(&sources, Path::new("prepared"), &log, &progress)?;
```

`pack_facts(resources, out, log)` writes an archive from a finished preparation.