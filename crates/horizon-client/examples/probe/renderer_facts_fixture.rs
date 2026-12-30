//! Prints Horizon's renderer facts for the vanilla entity types `VanillaRendererFactsExporter` lists
//! (tools/test_renderer_facts_parity.py): one `<id>\tspecies\t<Species>` line per type in the mob table,
//! then per type the transforms of the `CustomHeadLayer` its renderer adds (`<id>\thead\t<y> <skull y>
//! <horizontal> <vertical>`) with `<id>\tlayer\tcustom_head` (`renderer_facts::head_transforms`),
//! whether its renderer extends `HumanoidMobRenderer` (`<id>\tlayer\twings`,
//! `renderer_facts::has_wings_layer`), and whether its stock layer mask names an armour layer and a
//! held item (`<id>\tlayer\tarmor`, `<id>\tlayer\theld`), and whether its renderer draws
//! a second shell of the body over its own (`<id>\tlayer\touter`, the `#outer` models of
//! `render::layers`). Then the thrown kinds the game draws as `ThrownItemRenderer`'s item
//! billboard or by their own means (`<id>\tprojectile\t<item_billboard|other>`,
//! `ProjectileKind::is_item_billboard`).
//!
//! usage: renderer_facts_fixture RESOURCES VANILLA OUTPUT
use horizon_client::mobs::render::{self, WornArmor};
use horizon_client::mobs::renderer_facts::{self, HeadTransforms};
use horizon_client::mobs::stock_layer_mask;
use horizon_client::mobs::{Mob, MobTypes};
use horizon_client::projectiles::ProjectileKind;
use mod_api::StockLayer;
use std::{collections::BTreeSet, fs, path::Path, sync::Arc};

pub fn main() -> horizon_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let root = Path::new(
        args.get(1)
            .ok_or("usage: renderer_facts_fixture RESOURCES VANILLA OUTPUT")?,
    );
    let types = MobTypes::load(root)?;
    let vanilla = fs::read_to_string(args.get(2).ok_or("missing VANILLA")?)?;
    let mut out = BTreeSet::new();
    for id in vanilla
        .lines()
        .map(|l| l.split('\t').next().unwrap_or_default())
    {
        let Some(kind) = types.types.get(id) else {
            continue;
        };
        let species = kind.species;
        out.insert(format!("{id}\tspecies\t{species:?}"));
        // The mob's own head transforms, as the game draws the head slot with: an avatar's are the
        // default ones, any other mob's are its species'.
        let mob = Mob::new(
            1,
            Arc::new(kind.clone()),
            horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
            0.0,
        );
        let transforms = if render::avatar(&mob) {
            Some(HeadTransforms::DEFAULT.values())
        } else {
            renderer_facts::head_transforms(species).map(|t| t.values())
        };
        if let Some([y, skull, horizontal, vertical]) = transforms {
            out.insert(format!("{id}\tlayer\tcustom_head"));
            out.insert(format!("{id}\thead\t{y} {skull} {horizontal} {vertical}"));
        }
        if renderer_facts::has_wings_layer(species) {
            out.insert(format!("{id}\tlayer\twings"));
        }
        let layers = stock_layer_mask::supported_for_species(species).to_vec();
        if layers.iter().any(|l| matches!(l, StockLayer::Armor(..))) {
            out.insert(format!("{id}\tlayer\tarmor"));
        }
        if layers.iter().any(|l| matches!(l, StockLayer::HeldItem(_))) {
            out.insert(format!("{id}\tlayer\theld"));
        }
        // The shell vanilla's `DrownedOuterLayer`, `FrostbiteOuterLayer`, `SkeletonClothingLayer`
        // and `SlimeOuterLayer` draw over the body: the layer list names its model `#outer`.
        let drawn = render::layers(&mob, 0.0, &WornArmor::default());
        if drawn.iter().any(|l| l.model.ends_with("#outer")) {
            out.insert(format!("{id}\tlayer\touter"));
        }
    }
    // The thrown kinds the comparison names: the four vanilla draws as `ThrownItemRenderer`'s
    // item billboard, and llama spit, which it draws with a model of its own. Vanilla's renderer
    // serves the fireballs, the potions and the experience bottle as well; they are not compared.
    for (id, kind) in [
        ("minecraft:snowball", ProjectileKind::Snowball),
        ("minecraft:egg", ProjectileKind::Egg),
        ("minecraft:ender_pearl", ProjectileKind::EnderPearl),
        ("minecraft:ice_ball", ProjectileKind::IceBall),
        ("minecraft:llama_spit", ProjectileKind::LlamaSpit),
    ] {
        let fact = if kind.is_item_billboard() {
            "item_billboard"
        } else {
            "other"
        };
        out.insert(format!("{id}\tprojectile\t{fact}"));
    }
    fs::write(
        args.get(3).ok_or("missing OUTPUT")?,
        out.into_iter().collect::<Vec<_>>().join("\n") + "\n",
    )?;
    Ok(())
}
